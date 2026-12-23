//! SefaVoice masaüstü uygulaması.
//!
//! T006 asgari arayüzü (eframe + glow), T012 tam arayüz. T013 sertleştirmesi: DLL arama
//! sırası (`SetDefaultDllDirectories` burada + bağlayıcıda `/DEPENDENTLOADFLAG:0x800`,
//! `build.rs`), gömülü manifest (`res/sefavoice.manifest`), dosyaya döndürmeli log ve yükü
//! ayıklayan panik kancası ([`applog`]).
//!
//! - Kimlik ve sabitlenmiş eş: `%APPDATA%\SefaVoice\secrets.bin` (DPAPI, ADR-008), **her zaman**
//!   — taşınabilir kipte de (T011 M3). Taşınabilir kipte (`SefaVoice.portable` işaret dosyası
//!   exe'nin yanında) yalnız sır içermeyen veri (`settings.toml`, güvenlik duvarı notu işareti)
//!   `SefaVoice-data\` altındadır.
//! - Ayar dosyası `settings.toml` (T011; sır/adres içermez). T012: arayüzden değişen ayarlar
//!   UI thread'i dışında kaydedilir ([`settings_saver`]). Tek örnek: ikinci başlatma ilk
//!   örneğe yalnız "göster" iletir ve çıkar.
//! - Uygulama güvenlik duvarı kuralı eklemez, yönetici izni istemez; ilk dinlemeden önce
//!   uygulama içi ön açıklama gösterir (`ui::FIREWALL_NOTE`).
//! - Telemetri yok; davet metni, anahtar, SAS ve IP loglanmaz.
//! - T012: bütün arayüz kararları [`vm`] görünüm-modellerindedir (her işletim sisteminde
//!   derlenir ve test edilir); pencere Windows'ta ve macOS deneme sürümünde, WASAPI ve Win32
//!   kodu yalnız Windows'ta derlenir.
//! - T015-B / ADR-011 — macOS (Apple Silicon) deneme sürümü: veri ve log
//!   `~/Library/Application Support/SefaVoice`, sırlar oturum anahtar zincirinde
//!   (`sv_secrets::keychain`), ses `sv_audio_io::cpal_backend` (CoreAudio), arayüz wgpu
//!   (Metal; `SEFAVOICE_RENDERER=glow` ile yedek). Tek örnek denetimi, tepsi, kısayollar,
//!   bas-konuş, otomatik başlatma ve güç/ağ bildirimleri yok ([`vm::caps`]); pencereyi
//!   kapatmak uygulamayı kapatır. `SetDefaultDllDirectories` yalnız Windows'tadır.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#[cfg(any(windows, target_os = "macos"))]
mod app;
#[cfg_attr(not(any(windows, target_os = "macos")), allow(dead_code))]
mod applog;
#[cfg(any(windows, target_os = "macos"))]
mod clipboard;
#[cfg(any(windows, target_os = "macos"))]
mod platform;
#[cfg_attr(not(any(windows, target_os = "macos")), allow(dead_code))]
mod settings_saver;
mod stream_lost;
#[cfg(any(windows, target_os = "macos"))]
mod ui;
/// T021: shared drawing parts (grouped rows, buttons, glass, icons).
#[cfg(any(windows, target_os = "macos"))]
mod ui_kit;
/// T021: light/dark look following the system theme; system font.
#[cfg(any(windows, target_os = "macos"))]
mod ui_theme;
#[cfg_attr(not(any(windows, target_os = "macos")), allow(dead_code))]
mod vm;

/// Windows ve macOS dışı: pencere yok (yalnız görünüm-modeli testleri derlenir).
#[cfg(not(any(windows, target_os = "macos")))]
fn main() {
    eprintln!("SefaVoice yalnız Windows'ta (ve macOS deneme sürümünde) çalışır.");
}

#[cfg(windows)]
fn main() {
    // T013 / ADR-009: ilk iş DLL arama sırasını daraltmak — bundan sonra `LoadLibrary`
    // (ör. opengl32, dxgi, d3d12, ses sürücüsü yardımcıları) exe klasörüne ve geçerli dizine
    // bakmaz, yalnız System32'ye. Statik içe aktarımlar için aynı kural bağlayıcıdaki
    // `/DEPENDENTLOADFLAG:0x800` ile uygulanır (`build.rs`).
    harden_dll_search();
    desktop::run();
}

/// macOS deneme sürümü (ADR-011): `eframe::run_native` bu (ana) iş parçacığında çalışır —
/// winit olay döngüsü macOS'ta ana iş parçacığında olmak zorundadır.
#[cfg(target_os = "macos")]
fn main() {
    desktop::run();
}

/// `SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32)`. Başarısızlık (çok eski Windows)
/// uygulamayı durdurmaz; sonuç loglanır (log henüz kurulmadığından `desktop::run` içinde).
#[cfg(windows)]
fn harden_dll_search() -> bool {
    use windows::Win32::System::LibraryLoader::{
        LOAD_LIBRARY_SEARCH_SYSTEM32, SetDefaultDllDirectories,
    };
    // SAFETY: argüman yalnız bir bayrak sabitidir; işlev işaretçi almaz, süreç geneli DLL
    // arama yolunu değiştirir. Henüz başka thread yok (main'in ilk satırı).
    let ok = unsafe { SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32) }.is_ok();
    DLL_SEARCH_HARDENED.store(ok, std::sync::atomic::Ordering::Relaxed);
    ok
}

#[cfg(windows)]
static DLL_SEARCH_HARDENED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Pencereli uygulama (Windows ürünü ve macOS deneme sürümü). Platforma özgü kısımlar
/// `cfg` kollarındadır; Windows yolu T013'teki gibidir.
#[cfg(any(windows, target_os = "macos"))]
mod desktop {
    use std::net::{IpAddr, Ipv4Addr, SocketAddr};
    use std::path::PathBuf;
    use std::sync::Arc;

    use eframe::egui;
    use sv_core::audio::DeviceSelector;
    use sv_engine::session::{BackendFactory, CandidateSource, RuntimeConfig};
    use sv_platform::settings_store::{self, DataLocation, LoadNote, Loaded, SettingsFile};
    use sv_secrets::store::SecretStore;

    use crate::platform;
    use crate::{app, settings_saver};

    /// Ses arka ucu: Windows'ta WASAPI, macOS deneme sürümünde CoreAudio (`cpal`; T015-A).
    #[cfg(windows)]
    pub type DeviceBackendImpl = sv_audio_io::wasapi_backend::WasapiBackend;
    /// Ses arka ucu: Windows'ta WASAPI, macOS deneme sürümünde CoreAudio (`cpal`; T015-A).
    #[cfg(target_os = "macos")]
    pub type DeviceBackendImpl = sv_audio_io::cpal_backend::CpalBackend;

    /// Veri dizini: `%APPDATA%\SefaVoice` ya da taşınabilir kipte exe yanındaki
    /// `SefaVoice-data`; macOS'ta `~/Library/Application Support/SefaVoice`. Yol loglanmaz
    /// (kullanıcı adı).
    fn data_location() -> Option<DataLocation> {
        settings_store::data_location()
    }

    fn data_dir() -> Option<PathBuf> {
        data_location().map(|l| l.dir)
    }

    /// Ayarları yükler; dosya yoksa varsayılanları yazar. Hata ayrıntısı/yol loglanmaz.
    fn load_settings(loc: Option<&DataLocation>) -> Loaded {
        let Some(loc) = loc else {
            return Loaded {
                file: SettingsFile::default(),
                note: LoadNote::Unreadable,
                read_only: true,
            };
        };
        let path = loc.settings_path();
        let loaded = settings_store::load(&path);
        match loaded.note {
            LoadNote::Ok => {}
            LoadNote::Missing => {
                let _ = std::fs::create_dir_all(&loc.dir);
                if let Err(e) = settings_store::save(&path, &loaded.file, &loaded) {
                    tracing::warn!(error = %e, "app: default settings not written");
                }
            }
            note => tracing::warn!(?note, "app: settings file not used as is"),
        }
        loaded
    }

    /// Güvenlik duvarı notu işareti: yalnız "not gösterildi" bilgisi (`1`), sır değil;
    /// ayarlarla birlikte taşınır.
    fn firewall_marker() -> Option<PathBuf> {
        data_dir().map(|d| d.join("firewall-note-seen"))
    }

    fn mark_firewall_note_seen() {
        if let (Some(d), Some(p)) = (data_dir(), firewall_marker()) {
            let _ = std::fs::create_dir_all(d);
            let _ = std::fs::write(p, b"1");
        }
    }

    /// Sır deposu her zaman `%APPDATA%\SefaVoice` altındadır (taşınabilir kipte de; T011 M3).
    #[cfg(windows)]
    fn secret_store() -> Option<Arc<dyn SecretStore>> {
        let dir = settings_store::secrets_dir()?;
        std::fs::create_dir_all(&dir).ok()?;
        Some(Arc::new(sv_secrets::dpapi::DpapiStore::new(
            dir.join(settings_store::SECRETS_FILE),
        )))
    }

    /// macOS deneme sürümü (ADR-011): oturum anahtar zinciri; düz dosyaya yedek yok.
    #[cfg(target_os = "macos")]
    fn secret_store() -> Option<Arc<dyn SecretStore>> {
        Some(Arc::new(sv_secrets::keychain::KeychainStore::new()))
    }

    #[cfg(windows)]
    fn backend() -> BackendFactory {
        Box::new(|| {
            Some(Box::new(DeviceBackendImpl::default())
                as Box<dyn sv_engine::pipeline::DeviceBackend>)
        })
    }

    /// macOS: no device watcher; a stream that ends by itself is reported through
    /// `on_stream_lost` (owner thread, not real-time) to [`crate::stream_lost::MAILBOX`], and
    /// the UI thread forwards `EngineEvent::AudioStreamLost` to the session (the controller
    /// reopens the stream, as on Windows). The hook logs nothing and carries no device id.
    #[cfg(target_os = "macos")]
    fn backend() -> BackendFactory {
        use sv_audio_io::cpal_backend::{CpalConfig, StreamLostHook};
        Box::new(|| {
            let hook: StreamLostHook =
                Arc::new(|direction, _error| crate::stream_lost::MAILBOX.post(direction));
            let config = CpalConfig {
                on_stream_lost: Some(hook),
                ..CpalConfig::default()
            };
            Some(Box::new(DeviceBackendImpl::new(config))
                as Box<dyn sv_engine::pipeline::DeviceBackend>)
        })
    }

    /// Ayarlar sayfasının cihaz listesi için arka uç (kısa ömürlü yardımcı thread'de kurulur).
    pub fn device_lister() -> DeviceBackendImpl {
        DeviceBackendImpl::default()
    }

    /// Oturum yapılandırması: port ve ses cihazları ayar dosyasından (T012; boş = Windows
    /// varsayılanı), IPv6 anahtarı da (T024). Cihaz kimliği loglanmaz.
    pub fn runtime(port: u16, file: &SettingsFile) -> RuntimeConfig {
        let mut cfg = RuntimeConfig {
            bind: SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), port),
            candidates: CandidateSource::Auto,
            ..RuntimeConfig::default()
        };
        crate::vm::settings::apply_network(&mut cfg.session, &file.settings.network);
        let audio = &file.settings.audio;
        if let Some(id) = audio.input_device.clone() {
            cfg.session.pipeline.capture.device = DeviceSelector::Id(id);
        }
        if let Some(id) = audio.output_device.clone() {
            cfg.session.pipeline.render.device = DeviceSelector::Id(id);
        }
        cfg
    }

    /// Çizici: Windows'ta glow (T013'teki gibi), yalnız `SEFAVOICE_RENDERER=wgpu` ise wgpu
    /// (T020: OpenGL 2.0'sız ekran görüntüsü koşucusu); macOS'ta wgpu (Metal),
    /// `SEFAVOICE_RENDERER=glow` ise glow ([`crate::vm::caps::renderer`]).
    fn renderer() -> eframe::Renderer {
        use crate::vm::caps;
        let env = std::env::var_os(caps::RENDERER_ENV);
        match caps::renderer(caps::CURRENT, env.as_deref()) {
            caps::Renderer::Glow => eframe::Renderer::Glow,
            caps::Renderer::Wgpu => eframe::Renderer::Wgpu,
        }
    }

    /// Platform thread'i (tray, kısayollar, cihaz/güç/ağ olayları). Posta kutusu UI'yi tek
    /// `request_repaint` ile uyandırır.
    #[cfg(windows)]
    fn start_platform(
        ctx: &egui::Context,
        settings: &SettingsFile,
        show: &platform::ShowSlot,
    ) -> Option<platform::PlatformBridge> {
        let c = ctx.clone();
        platform::PlatformBridge::start(settings, Arc::new(move || c.request_repaint()), show)
    }

    #[cfg(windows)]
    pub fn run() {
        // T013 / ADR-010: dosyaya döndürmeli log (`%APPDATA%\SefaVoice\logs`, yalnız kendi
        // hedeflerimiz) + yükü ayıklayan panik kancası. Yol loglanmaz.
        crate::applog::init(settings_store::secrets_dir().as_deref());
        if !crate::DLL_SEARCH_HARDENED.load(std::sync::atomic::Ordering::Relaxed) {
            tracing::warn!("app: SetDefaultDllDirectories failed; DLL search not narrowed");
        }

        // Tek örnek: ikinci örnek ilk örneğe "göster" iletir ve çıkar (arayüz açılmaz).
        let show_slot = platform::ShowSlot::default();
        let _instance = {
            let slot = show_slot.clone();
            match sv_platform::single_instance::acquire(Box::new(move || {
                if let Some(p) = slot.get() {
                    let _ = p.show_requested();
                }
            })) {
                Ok(sv_platform::single_instance::Instance::Primary(g)) => Some(g),
                Ok(sv_platform::single_instance::Instance::Secondary { notified }) => {
                    tracing::info!(notified, "app: already running");
                    return;
                }
                // Kanal kurulamadı: uygulama yine açılır (tek örnek garantisi yok).
                Err(e) => {
                    tracing::warn!(error = %e, "app: single instance unavailable");
                    None
                }
            }
        };

        let location = data_location();
        let loaded = load_settings(location.as_ref());
        let saver = settings_saver::SettingsSaver::start(
            location.as_ref().map(DataLocation::settings_path),
            loaded.note,
            loaded.read_only,
        );
        let settings = loaded.file.clone();

        let Some(store) = secret_store() else {
            tracing::error!("app: data directory unavailable");
            return;
        };
        let startup = app::Startup {
            store,
            backend: Some(backend),
            firewall_note_seen: firewall_marker().is_some_and(|p| p.exists()),
            mark_firewall_note_seen,
            settings: settings.clone(),
            load_note: loaded.note,
            read_only: loaded.read_only,
            saver,
        };
        if !settings.platform.adaptive_network {
            tracing::info!("app: adaptive network behaviour off (settings file)");
        }
        let renderer = renderer();
        tracing::info!(?renderer, "app: renderer");
        let options = eframe::NativeOptions {
            renderer,
            viewport: egui::ViewportBuilder::default()
                .with_title("SefaVoice")
                .with_inner_size(crate::vm::look::WINDOW_SIZE)
                .with_min_inner_size(crate::vm::look::MIN_WINDOW_SIZE),
            ..eframe::NativeOptions::default()
        };
        let r = eframe::run_native(
            "SefaVoice",
            options,
            Box::new(move |cc| {
                // T021: theme preference (follow the system) and the system font.
                crate::ui_theme::install(&cc.egui_ctx);
                let bridge = start_platform(&cc.egui_ctx, &settings, &show_slot);
                Ok(Box::new(app::SefaApp::new(&cc.egui_ctx, startup, bridge)))
            }),
        );
        if let Err(e) = r {
            tracing::error!(error = %e, "app: ui failed");
        }
    }

    /// macOS deneme sürümü (ADR-011): tek örnek denetimi, tepsi ve platform thread'i yok;
    /// pencereyi kapatmak uygulamayı kapatır. T018: köprü yalnız kısayol yolunu taşır
    /// (dinleme kancası yalnız kullanılabilir bir tuş atanmışken ve "Girdi İzleme" izni
    /// varken çalışır; izin burada istenmez).
    #[cfg(target_os = "macos")]
    pub fn run() {
        // ADR-010: dosyaya döndürmeli log `~/Library/Application Support/SefaVoice/logs`
        // (yalnız kendi hedeflerimiz) + yükü ayıklayan panik kancası. Yol loglanmaz.
        let location = data_location();
        crate::applog::init(location.as_ref().map(|l| l.dir.as_path()));
        tracing::info!("app: macOS trial build (no tray, autostart, single instance)");

        let loaded = load_settings(location.as_ref());
        let saver = settings_saver::SettingsSaver::start(
            location.as_ref().map(DataLocation::settings_path),
            loaded.note,
            loaded.read_only,
        );
        let settings = loaded.file.clone();
        let Some(store) = secret_store() else {
            tracing::error!("app: secret store unavailable");
            return;
        };
        let startup = app::Startup {
            store,
            backend: Some(backend),
            firewall_note_seen: firewall_marker().is_some_and(|p| p.exists()),
            mark_firewall_note_seen,
            settings,
            load_note: loaded.note,
            read_only: loaded.read_only,
            saver,
        };
        if !startup.settings.platform.adaptive_network {
            tracing::info!("app: adaptive network behaviour off (settings file)");
        }
        let renderer = renderer();
        tracing::info!(?renderer, "app: renderer");
        let options = eframe::NativeOptions {
            renderer,
            viewport: egui::ViewportBuilder::default()
                .with_title("SefaVoice")
                .with_inner_size(crate::vm::look::WINDOW_SIZE)
                .with_min_inner_size(crate::vm::look::MIN_WINDOW_SIZE),
            ..eframe::NativeOptions::default()
        };
        let r = eframe::run_native(
            "SefaVoice",
            options,
            Box::new(move |cc| {
                // T021: theme preference (follow the system) and the system font.
                crate::ui_theme::install(&cc.egui_ctx);
                let c = cc.egui_ctx.clone();
                let bridge = platform::PlatformBridge::start(
                    &startup.settings,
                    Arc::new(move || c.request_repaint()),
                );
                Ok(Box::new(app::SefaApp::new(&cc.egui_ctx, startup, bridge)))
            }),
        );
        if let Err(e) = r {
            tracing::error!(error = %e, "app: ui failed");
        }
    }
}
