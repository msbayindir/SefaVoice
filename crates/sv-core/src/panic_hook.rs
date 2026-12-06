//! Yükü ayıklayan panik kancası iskeleti (ADR-010, SECURITY §3 #18).
//!
//! Panik mesajı (yük) sır, adres ya da ağdan gelen içerik taşıyabilir; bu yüzden kanca
//! yükü **hiç okumaz**: yalnızca kaynak konumu ve thread adı raporlanır. Minidump yazılmaz.
//! Pipeline thread'inin panikten sonra yeniden başlatılması T005'tedir (`catch_unwind`).
//!
//! ```
//! use sv_core::panic_hook::{install_redacting_panic_hook, PanicReport};
//!
//! fn sink(report: &PanicReport) {
//!     // Gerçek uygulama: RT dışı log yazıcısına iletir (T005/T013).
//!     let _ = report.line;
//! }
//!
//! install_redacting_panic_hook(sink);
//! let result = std::panic::catch_unwind(|| -> u32 { panic!("sır: hunter2") });
//! assert!(result.is_err());
//! let _ = std::panic::take_hook(); // varsayılan kancaya dön
//! ```

use std::panic::PanicHookInfo;

/// Paniğin redakte edilmiş özeti: yük içermez.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PanicReport {
    /// Kaynak dosya (derleme zamanı yolu); bilinmiyorsa boş.
    pub file: String,
    /// Satır; bilinmiyorsa 0.
    pub line: u32,
    /// Sütun; bilinmiyorsa 0.
    pub column: u32,
    /// Panikleyen thread'in adı (yalnızca bizim verdiğimiz adlar; ör. `sv-tx`).
    pub thread: Option<String>,
}

impl PanicReport {
    /// Panik bilgisinden redakte rapor üretir; yük (`payload`) okunmaz.
    pub fn from_hook_info(info: &PanicHookInfo<'_>) -> Self {
        let (file, line, column) = info.location().map_or((String::new(), 0, 0), |l| {
            (l.file().to_owned(), l.line(), l.column())
        });
        Self {
            file,
            line,
            column,
            thread: std::thread::current().name().map(str::to_owned),
        }
    }
}

/// Süreç genelinde yükü ayıklayan panik kancasını kurar; önceki kancanın yerini alır.
///
/// `sink` panik yolunda çağrılır: kendisi paniklememeli ve bloklamamalıdır.
pub fn install_redacting_panic_hook(sink: fn(&PanicReport)) {
    std::panic::set_hook(Box::new(move |info| {
        sink(&PanicReport::from_hook_info(info));
    }));
}

/// Raporu stderr'e yazan basit hedef (konsollu araçlar için). Yazma hatası yok sayılır.
pub fn stderr_sink(report: &PanicReport) {
    use std::io::Write as _;
    let thread = report.thread.as_deref().unwrap_or("?");
    let _ = writeln!(
        std::io::stderr(),
        "panic at {}:{}:{} (thread {thread}); payload redacted",
        report.file,
        report.line,
        report.column
    );
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    static CAPTURED: Mutex<Vec<String>> = Mutex::new(Vec::new());

    fn capture(report: &PanicReport) {
        if let Ok(mut v) = CAPTURED.lock() {
            v.push(format!("{report:?}"));
        }
    }

    #[test]
    fn hook_never_sees_payload() {
        install_redacting_panic_hook(capture);
        let canary = "SECRET-CANARY-203.0.113.9";
        let joined = std::thread::Builder::new()
            .name("sv-test-panic".to_owned())
            .spawn(move || {
                if !canary.is_empty() {
                    panic!("{canary}");
                }
            })
            .unwrap()
            .join();
        let _ = std::panic::take_hook();
        assert!(joined.is_err());
        let captured = CAPTURED.lock().unwrap().clone();
        assert_eq!(captured.len(), 1, "{captured:?}");
        let report = &captured[0];
        assert!(!report.contains("CANARY"), "{report}");
        assert!(!report.contains("203.0.113.9"), "{report}");
        assert!(report.contains("panic_hook.rs"), "{report}");
        assert!(report.contains("sv-test-panic"), "{report}");
    }
}
