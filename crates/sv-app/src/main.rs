//! SefaVoice masaüstü uygulaması.
//!
//! T006 asgari arayüzü (eframe + glow). Tam arayüz T012, paketleme sertleştirmesi
//! (`SetDefaultDllDirectories`, `/DEPENDENTLOADFLAG`) T013'te yazılır.
//!
//! - Kimlik ve sabitlenmiş eş: `%APPDATA%\SefaVoice\secrets.bin` (DPAPI, ADR-008), **her zaman**
//!   — taşınabilir kipte de (T011 M3). Taşınabilir kipte (`SefaVoice.portable` işaret dosyası
//!   exe'nin yanında) yalnız sır içermeyen veri (`settings.toml`, güvenlik duvarı notu işareti)
//!   `SefaVoice-data\` altındadır.
//! - Ayar dosyası `settings.toml` (T011; sır/adres içermez). Tek örnek: ikinci başlatma ilk
//!   örneğe yalnız "göster" iletir ve çıkar.
//! - Uygulama güvenlik duvarı kuralı eklemez, yönetici izni istemez; ilk dinlemeden önce
//!   uygulama içi ön açıklama gösterir (`ui::FIREWALL_NOTE`).
//! - Telemetri yok; davet metni, anahtar, SAS ve IP loglanmaz.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod clipboard;
mod platform;
mod ui;

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;

use eframe::egui;
use sv_engine::session::{BackendFactory, CandidateSource, RuntimeConfig};
use sv_platform::settings_store::{self, DataLocation, LoadNote, SettingsFile};
use sv_secrets::store::SecretStore;

/// Varsayılan sabit UDP portu: eşleşmiş aramada karşı tarafın girdiği adres yeniden
/// başlatmadan sonra da geçerli kalsın diye (doluysa sistem seçer). Ayar dosyası T011.
const DEFAULT_PORT: u16 = 47_820;

/// Veri dizini: `%APPDATA%\SefaVoice` ya da taşınabilir kipte exe yanındaki `SefaVoice-data`
/// (Windows dışında geçerli dizin altında `SefaVoice-dev`). Yol loglanmaz (kullanıcı adı).
fn data_location() -> Option<DataLocation> {
    #[cfg(windows)]
    {
        settings_store::data_location()
    }
    #[cfg(not(windows))]
    {
        Some(DataLocation {
            dir: PathBuf::from("SefaVoice-dev"),
            portable: false,
        })
    }
}

fn data_dir() -> Option<PathBuf> {
    data_location().map(|l| l.dir)
}

/// Ayarları yükler; dosya yoksa varsayılanları yazar. Hata ayrıntısı/yol loglanmaz.
fn load_settings(loc: Option<&DataLocation>) -> SettingsFile {
    let Some(loc) = loc else {
        return SettingsFile::default();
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
    loaded.file
}

/// Güvenlik duvarı notu işareti: yalnız "not gösterildi" bilgisi (`1`), sır değil; ayarlarla
/// birlikte taşınır.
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

#[cfg(not(windows))]
fn secret_store() -> Option<Arc<dyn SecretStore>> {
    // Windows dışı yalnız geliştirme: kalıcı kayıt yok.
    Some(Arc::new(sv_secrets::memory::MemoryStore::new()))
}

#[cfg(windows)]
fn backend() -> BackendFactory {
    Box::new(|| {
        Some(
            Box::new(sv_audio_io::wasapi_backend::WasapiBackend::default())
                as Box<dyn sv_engine::pipeline::DeviceBackend>,
        )
    })
}

#[cfg(not(windows))]
fn backend() -> BackendFactory {
    Box::new(|| None)
}

fn runtime(port: u16) -> RuntimeConfig {
    RuntimeConfig {
        bind: SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), port),
        candidates: CandidateSource::Auto,
        ..RuntimeConfig::default()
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

#[cfg(not(windows))]
fn start_platform(
    _ctx: &egui::Context,
    _settings: &SettingsFile,
    _show: &platform::ShowSlot,
) -> Option<platform::PlatformBridge> {
    None
}

fn main() {
    let _ = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::INFO)
        .with_target(true)
        .try_init();

    // Tek örnek: ikinci örnek ilk örneğe "göster" iletir ve çıkar (arayüz açılmaz).
    let show_slot = platform::ShowSlot::default();
    #[cfg(windows)]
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
    let settings = load_settings(location.as_ref());

    let Some(store) = secret_store() else {
        tracing::error!("app: data directory unavailable");
        return;
    };
    let startup = app::Startup {
        runtime: runtime(DEFAULT_PORT),
        runtime_fallback: runtime(0),
        store,
        backend: Some(backend),
        firewall_note_seen: firewall_marker().is_some_and(|p| p.exists()),
        mark_firewall_note_seen,
        start_hidden: settings.settings.ui.start_hidden,
        close_to_tray: settings.settings.ui.close_to_tray,
        ptt: platform::effective_ptt(&settings),
        adapt: platform::effective_adapt(&settings),
    };
    if !startup.adapt.enabled {
        tracing::info!("app: adaptive network behaviour off (settings file)");
    }
    let options = eframe::NativeOptions {
        renderer: eframe::Renderer::Glow,
        viewport: egui::ViewportBuilder::default()
            .with_title("SefaVoice")
            .with_inner_size([560.0, 460.0])
            .with_min_inner_size([420.0, 320.0]),
        ..eframe::NativeOptions::default()
    };
    let r = eframe::run_native(
        "SefaVoice",
        options,
        Box::new(move |cc| {
            let bridge = start_platform(&cc.egui_ctx, &settings, &show_slot);
            Ok(Box::new(app::SefaApp::new(&cc.egui_ctx, startup, bridge)))
        }),
    );
    if let Err(e) = r {
        tracing::error!(error = %e, "app: ui failed");
    }
}
