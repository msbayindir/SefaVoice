//! sv-app derleme betiği (T013, ADR-009). Yeni bağımlılık yok; yalnız bağlayıcı argümanları.
//!
//! Yalnız `target_os = "windows"` + `target_env = "msvc"` hedefinde ve yalnız `sefavoice`
//! ikilisine (`cargo:rustc-link-arg-bin`) uygulanır; kütüphane crate'leri ve diğer araç
//! ikilileri etkilenmez:
//! - `/MANIFEST:EMBED /MANIFESTINPUT:res/sefavoice.manifest /MANIFESTUAC:NO` — PerMonitorV2
//!   DPI, `asInvoker`, Windows 10/11 `supportedOS` manifesti exe'ye gömülür.
//! - `/DEPENDENTLOADFLAG:0x800` (`LOAD_LIBRARY_SEARCH_SYSTEM32`) — statik içe aktarılan
//!   DLL'ler yalnız System32'den yüklenir (exe klasöründen değil). Çalışma zamanındaki
//!   `LoadLibrary` çağrıları için `main` başında `SetDefaultDllDirectories` çağrılır.
//! - `/PDBALTPATH:%_PDB%` — PDB'nin tam yolu yerine yalnız dosya adı gömülür (T001-D12;
//!   kaynak yolları için `--remap-path-prefix`: `packaging/build-dist.ps1`).
//! - Simge: Windows SDK `rc.exe` bulunursa `res/sefavoice.rc` derlenip `.res` bağlanır.
//!   Bulunamazsa ya da başarısız olursa derleme **durmaz** (yalnız `cargo:warning`); CI
//!   simge kaynağının ikilide olduğunu ayrıca doğrular (`packaging/check-pe.ps1`).
//!   `rc.exe` yolu `SEFAVOICE_RC` ortam değişkeniyle de verilebilir.
//!
//! Hata denetimi CI'dadır (`packaging/check-pe.ps1`): manifest ve `DependentLoadFlags`
//! son ikilide okunur.

use std::path::{Path, PathBuf};
use std::process::Command;

const BIN: &str = "sefavoice";

fn link_arg(arg: &str) {
    println!("cargo:rustc-link-arg-bin={BIN}={arg}");
}

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=res/sefavoice.manifest");
    println!("cargo:rerun-if-changed=res/sefavoice.rc");
    println!("cargo:rerun-if-changed=res/sefavoice.ico");
    println!("cargo:rerun-if-env-changed=SEFAVOICE_RC");

    let os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let target_env = std::env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    if os != "windows" || target_env != "msvc" {
        return;
    }
    let Some(manifest_dir) = std::env::var_os("CARGO_MANIFEST_DIR").map(PathBuf::from) else {
        println!("cargo:warning=sv-app: CARGO_MANIFEST_DIR missing; hardening flags not set");
        return;
    };
    let res = manifest_dir.join("res");

    link_arg("/MANIFEST:EMBED");
    link_arg(&format!(
        "/MANIFESTINPUT:{}",
        res.join("sefavoice.manifest").display()
    ));
    link_arg("/MANIFESTUAC:NO");
    link_arg("/DEPENDENTLOADFLAG:0x800");
    // T001-D12: exe'nin hata ayıklama dizinine PDB'nin tam yolu (derleyen makinedeki kullanıcı
    // klasörü) değil yalnız dosya adı yazılır.
    link_arg("/PDBALTPATH:%_PDB%");

    match compile_icon(&res) {
        Ok(res_file) => link_arg(&res_file.display().to_string()),
        Err(why) => println!("cargo:warning=sv-app: exe icon not embedded ({why})"),
    }
}

/// `res/sefavoice.rc` → `OUT_DIR/sefavoice.res` (Windows SDK `rc.exe`).
fn compile_icon(res: &Path) -> Result<PathBuf, String> {
    let out_dir = std::env::var_os("OUT_DIR")
        .map(PathBuf::from)
        .ok_or("OUT_DIR missing")?;
    let rc = find_rc().ok_or("rc.exe not found; set SEFAVOICE_RC or install the Windows SDK")?;
    let out = out_dir.join("sefavoice.res");
    let status = Command::new(&rc)
        .current_dir(res)
        .arg("/nologo")
        .arg("/fo")
        .arg(&out)
        .arg("sefavoice.rc")
        .status()
        .map_err(|e| format!("rc.exe could not start: {e}"))?;
    if !status.success() {
        return Err(format!("rc.exe failed: {status}"));
    }
    if !out.is_file() {
        return Err("rc.exe produced no .res".to_owned());
    }
    Ok(out)
}

/// `SEFAVOICE_RC`, ardından VS geliştirici isteminin `WindowsSdkVerBinPath`'i, ardından
/// `%ProgramFiles(x86)%\Windows Kits\10\bin\<en yüksek sürüm>\x64\rc.exe`.
fn find_rc() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("SEFAVOICE_RC").map(PathBuf::from) {
        return p.is_file().then_some(p);
    }
    if let Some(p) = std::env::var_os("WindowsSdkVerBinPath")
        .map(|d| PathBuf::from(d).join("x64").join("rc.exe"))
        .filter(|p| p.is_file())
    {
        return Some(p);
    }
    let base = std::env::var_os("ProgramFiles(x86)")
        .map(PathBuf::from)?
        .join("Windows Kits")
        .join("10")
        .join("bin");
    let mut best: Option<(Vec<u32>, PathBuf)> = None;
    for entry in std::fs::read_dir(&base).ok()?.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        // Sürüm dizinleri: 10.0.22621.0 gibi.
        let Some(ver) = name
            .split('.')
            .map(|p| p.parse::<u32>().ok())
            .collect::<Option<Vec<u32>>>()
        else {
            continue;
        };
        let rc = entry.path().join("x64").join("rc.exe");
        if rc.is_file() && best.as_ref().is_none_or(|(v, _)| ver > *v) {
            best = Some((ver, rc));
        }
    }
    best.map(|(_, p)| p)
}
