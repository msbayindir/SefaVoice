//! SefaVoice masaüstü uygulaması.
//!
//! T006 asgari arayüzü (eframe + glow). Tam arayüz T012, paketleme sertleştirmesi
//! (`SetDefaultDllDirectories`, `/DEPENDENTLOADFLAG`) T013'te yazılır.
//!
//! - Kimlik ve sabitlenmiş eş: `%APPDATA%\SefaVoice\secrets.bin` (DPAPI, ADR-008).
//! - Uygulama güvenlik duvarı kuralı eklemez, yönetici izni istemez; ilk dinlemeden önce
//!   uygulama içi ön açıklama gösterir (`ui::FIREWALL_NOTE`).
//! - Telemetri yok; davet metni, anahtar, SAS ve IP loglanmaz.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod clipboard;
mod ui;

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;

use eframe::egui;
use sv_engine::session::{BackendFactory, CandidateSource, RuntimeConfig};
use sv_secrets::store::SecretStore;

/// Varsayılan sabit UDP portu: eşleşmiş aramada karşı tarafın girdiği adres yeniden
/// başlatmadan sonra da geçerli kalsın diye (doluysa sistem seçer). Ayar dosyası T011.
const DEFAULT_PORT: u16 = 47_820;

/// `%APPDATA%\SefaVoice` (Windows dışında geçerli dizin altında `SefaVoice-dev`).
fn data_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        std::env::var_os("APPDATA").map(|p| PathBuf::from(p).join("SefaVoice"))
    }
    #[cfg(not(windows))]
    {
        Some(PathBuf::from("SefaVoice-dev"))
    }
}

fn firewall_marker() -> Option<PathBuf> {
    data_dir().map(|d| d.join("firewall-note-seen"))
}

fn mark_firewall_note_seen() {
    if let (Some(d), Some(p)) = (data_dir(), firewall_marker()) {
        let _ = std::fs::create_dir_all(d);
        let _ = std::fs::write(p, b"1");
    }
}

#[cfg(windows)]
fn secret_store() -> Option<Arc<dyn SecretStore>> {
    let dir = data_dir()?;
    std::fs::create_dir_all(&dir).ok()?;
    Some(Arc::new(sv_secrets::dpapi::DpapiStore::new(
        dir.join("secrets.bin"),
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

fn main() {
    let _ = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::INFO)
        .with_target(true)
        .try_init();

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
    };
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
        Box::new(move |cc| Ok(Box::new(app::SefaApp::new(&cc.egui_ctx, startup)))),
    );
    if let Err(e) = r {
        tracing::error!(error = %e, "app: ui failed");
    }
}
