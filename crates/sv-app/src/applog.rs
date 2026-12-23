//! Uygulama logu ve panik kancası (ADR-010, SECURITY §3 #18; T013).
//!
//! - **Hedef:** `%APPDATA%\SefaVoice\logs\sefavoice.log` — sır deposuyla aynı, kullanıcıya özel
//!   dizin; taşınabilir kipte de exe klasörüne log yazılmaz. Dizin yolu loglanmaz (kullanıcı
//!   adı içerir).
//! - **Döndürme ve sınır:** dosya [`MAX_FILE_BYTES`]'ı aşacaksa `sefavoice.1.log`,
//!   `sefavoice.2.log`… diye kaydırılır; en çok [`KEEP_ROTATED`] eski dosya tutulur. Toplam
//!   disk kullanımı ≈ `(KEEP_ROTATED + 1) × MAX_FILE_BYTES` (+ son satır). Döndürmeden sonra
//!   dosya açılamazsa log kapanıp kalmaz: sonraki kayıtlarda, aralarında en çok
//!   [`MAX_REOPEN_BACKOFF`] kayıt atlanarak sessizce yeniden denenir.
//! - **Süzgeç:** [`sv_engine::logging::targets`] — yalnız kendi crate'lerimiz; üçüncü taraf
//!   hedefler (ör. `quinn_udp`'nin IP içeren WARN'ı) her düzeyde kapalı. Kendi kodumuz sır,
//!   anahtar, davet ve IP'yi yalnız redakte eden tiplerle taşır ([`sv_core::redact`]).
//! - **Panik kancası:** [`sv_core::panic_hook`] — yük (panik mesajı) hiç okunmaz; log
//!   dosyasına yalnız kaynak konumu ve thread adı yazılır. Kanca bloklamaz: log yazıcısı
//!   başka bir thread'de kilitliyse panik satırı atlanır. Minidump yazılmaz.
//! - RT thread'leri log yazmaz (ADR-010); bu yazıcı RT dışı thread'ler içindir.

use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, PoisonError, TryLockError};

use sv_core::panic_hook::{self, PanicReport};
use tracing::level_filters::LevelFilter;
use tracing_subscriber::fmt::MakeWriter;
use tracing_subscriber::layer::SubscriberExt as _;

/// Log alt dizini (sır deposu dizininin altında).
pub const LOG_DIR: &str = "logs";
/// Etkin log dosyası.
pub const LOG_FILE: &str = "sefavoice.log";
/// Tek dosyanın üst sınırı (bayt).
pub const MAX_FILE_BYTES: u64 = 1024 * 1024;
/// Tutulan eski dosya sayısı (`sefavoice.1.log` … `sefavoice.N.log`).
pub const KEEP_ROTATED: usize = 2;
/// Ürün log düzeyi.
pub const PRODUCT_LEVEL: LevelFilter = LevelFilter::INFO;

/// `index` 0 → etkin dosya; `n` → `sefavoice.n.log`.
pub fn log_path(dir: &Path, index: usize) -> PathBuf {
    if index == 0 {
        dir.join(LOG_FILE)
    } else {
        dir.join(format!("sefavoice.{index}.log"))
    }
}

/// Etkin dosya açılamazsa (ör. döndürmeden sonra), yeniden açma denemeleri arasında atlanan
/// en çok kayıt sayısı. Her başarısız denemede bekleme ikiye katlanır (1, 2, 4 … bu sınır);
/// bu aradaki kayıtlar sessizce kaybolur. Böylece dosya kalıcı olarak kapanmaz, denemeler de
/// sınırlı kalır (RT dışı thread'de, kayıt başına en çok bir `open`).
pub const MAX_REOPEN_BACKOFF: u32 = 64;

struct State {
    dir: PathBuf,
    file: Option<File>,
    written: u64,
    max: u64,
    keep: usize,
    /// Sonraki yeniden açma denemesine kadar atlanacak kayıt sayısı.
    reopen_skip: u32,
    /// Son başarısız denemedeki bekleme (0 = dosya açık / hata yok).
    reopen_backoff: u32,
    /// Test: sonraki `n` açma denemesi başarısız sayılır.
    #[cfg(test)]
    fail_next_opens: u32,
}

impl State {
    /// Etkin dosyayı açar (`truncate`: döndürme sonrası boş dosya; değilse ekleme kipi).
    /// Başarısızlık sessizdir: dosya kapalı kalır ve yeniden deneme geri sayımı kurulur.
    fn open_active(&mut self, truncate: bool) {
        let mut opts = OpenOptions::new();
        opts.create(true);
        if truncate {
            opts.write(true).truncate(true);
        } else {
            opts.append(true);
        }
        #[cfg(test)]
        let injected = if self.fail_next_opens > 0 {
            self.fail_next_opens -= 1;
            true
        } else {
            false
        };
        #[cfg(not(test))]
        let injected = false;
        let opened = if injected {
            None
        } else {
            opts.open(log_path(&self.dir, 0)).ok()
        };
        match opened {
            Some(f) => {
                self.written = if truncate {
                    0
                } else {
                    f.metadata().map(|m| m.len()).unwrap_or(0)
                };
                self.file = Some(f);
                self.reopen_backoff = 0;
                self.reopen_skip = 0;
            }
            None => {
                self.file = None;
                self.written = 0;
                self.reopen_backoff = self
                    .reopen_backoff
                    .saturating_mul(2)
                    .clamp(1, MAX_REOPEN_BACKOFF);
                self.reopen_skip = self.reopen_backoff;
            }
        }
    }

    fn rotate(&mut self) {
        // Açık tanıtıcı kapatılır (Windows'ta açık dosya yeniden adlandırılamaz).
        self.file = None;
        if self.keep == 0 {
            let _ = std::fs::remove_file(log_path(&self.dir, 0));
        } else {
            let _ = std::fs::remove_file(log_path(&self.dir, self.keep));
            for i in (0..self.keep).rev() {
                let _ = std::fs::rename(log_path(&self.dir, i), log_path(&self.dir, i + 1));
            }
        }
        self.open_active(true);
    }

    fn write_record(&mut self, buf: &[u8]) {
        if self.file.is_none() {
            // Dosya kapalı (açma başarısız oldu): geri sayım bitince yeniden denenir.
            if self.reopen_skip > 0 {
                self.reopen_skip -= 1;
                return;
            }
            self.open_active(false);
            if self.file.is_none() {
                return;
            }
        }
        let len = u64::try_from(buf.len()).unwrap_or(u64::MAX);
        if self.written > 0 && self.written.saturating_add(len) > self.max {
            self.rotate();
        }
        // Yazma hatası yok sayılır: log kaybı uygulamayı durdurmaz.
        if let Some(f) = self.file.as_mut()
            && f.write_all(buf).is_ok()
        {
            self.written = self.written.saturating_add(len);
        }
    }
}

/// Boyut sınırlı, döndürmeli log dosyası. Her `write` çağrısı bir kayıttır
/// (`tracing_subscriber::fmt` olayı tek parça yazar); döndürme kayıt sınırında olur.
pub struct RotatingFile {
    state: Mutex<State>,
}

impl RotatingFile {
    /// `dir` altında etkin dosyayı ekleme kipinde açar (dizin yoksa oluşturur).
    pub fn open(dir: &Path, max: u64, keep: usize) -> io::Result<Self> {
        std::fs::create_dir_all(dir)?;
        let file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(log_path(dir, 0))?;
        let written = file.metadata().map(|m| m.len()).unwrap_or(0);
        Ok(Self {
            state: Mutex::new(State {
                dir: dir.to_path_buf(),
                file: Some(file),
                written,
                max: max.max(1),
                keep,
                reopen_skip: 0,
                reopen_backoff: 0,
                #[cfg(test)]
                fail_next_opens: 0,
            }),
        })
    }

    /// Bloklamadan yazar; kilit başkasındaysa `false` (panik yolu için).
    pub fn try_write_record(&self, buf: &[u8]) -> bool {
        let mut st = match self.state.try_lock() {
            Ok(g) => g,
            Err(TryLockError::Poisoned(p)) => p.into_inner(),
            Err(TryLockError::WouldBlock) => return false,
        };
        st.write_record(buf);
        let _ = st.file.as_mut().map(Write::flush);
        true
    }
}

impl Write for &RotatingFile {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let mut st = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        st.write_record(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        let mut st = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(f) = st.file.as_mut() {
            f.flush()?;
        }
        Ok(())
    }
}

/// `tracing_subscriber` yazıcı fabrikası.
#[derive(Clone)]
pub struct LogWriter(pub Arc<RotatingFile>);

impl<'a> MakeWriter<'a> for LogWriter {
    type Writer = &'a RotatingFile;

    fn make_writer(&'a self) -> Self::Writer {
        &self.0
    }
}

/// Ürün abonesi: düz metin (renk kodu yok) dosya katmanı + hedef süzgeci. Testler aynı
/// işlevi kullanır (kanarya taraması ürün yolunu sınar).
pub fn subscriber(
    writer: LogWriter,
    level: LevelFilter,
) -> impl tracing::Subscriber + Send + Sync + 'static {
    tracing_subscriber::registry()
        .with(sv_engine::logging::targets(level))
        .with(
            tracing_subscriber::fmt::layer()
                .with_writer(writer)
                .with_target(true)
                .with_thread_names(true),
        )
}

static PANIC_LOG: OnceLock<Arc<RotatingFile>> = OnceLock::new();

/// Panik satırı: yük yok; yalnız konum ve thread adı.
pub fn panic_line(report: &PanicReport) -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    format!(
        "unix={secs} ERROR sv_app::panic: panic at {}:{}:{} (thread {}); payload redacted\n",
        report.file,
        report.line,
        report.column,
        report.thread.as_deref().unwrap_or("?"),
    )
}

fn panic_sink(report: &PanicReport) {
    if let Some(f) = PANIC_LOG.get() {
        let _ = f.try_write_record(panic_line(report).as_bytes());
    }
    // Konsollu (debug) derlemede stderr'e de; release'de pencere alt sistemi stderr'i atar.
    if cfg!(debug_assertions) {
        panic_hook::stderr_sink(report);
    }
}

/// Yükü ayıklayan panik kancasını kurar; panik satırları `file`'a (varsa) yazılır.
/// Süreç genelidir; yalnız `main` başında bir kez çağrılır.
pub fn install_panic_hook(file: Option<Arc<RotatingFile>>) {
    if let Some(f) = file {
        let _ = PANIC_LOG.set(f);
    }
    panic_hook::install_redacting_panic_hook(panic_sink);
}

/// Ürün kurulumu: log dosyası (açılabildiyse) + küresel abone + panik kancası. Log dizini
/// açılamazsa uygulama logsuz çalışır (panik kancası yine kurulur).
pub fn init(secrets_dir: Option<&Path>) {
    let file = secrets_dir
        .and_then(|d| RotatingFile::open(&d.join(LOG_DIR), MAX_FILE_BYTES, KEEP_ROTATED).ok())
        .map(Arc::new);
    install_panic_hook(file.clone());
    if let Some(f) = file {
        let _ = tracing::subscriber::set_global_default(subscriber(LogWriter(f), PRODUCT_LEVEL));
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use std::net::{IpAddr, SocketAddr};
    use std::process::Command;
    use std::time::{Duration, Instant};

    use sv_core::net::control::{Candidate, CandidateList};
    use sv_core::redact::{
        AuthTag, LegId, PeerAddr, PublicKey, Redacted, SasWords, SecretBytes, SecretString,
    };
    use sv_net::identity::Identity;
    use sv_net::invite::HostInvite;

    /// Benzersiz geçici dizin (yeni bağımlılık yok).
    fn temp_dir(tag: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let d = std::env::temp_dir().join(format!(
            "sv-app-applog-{tag}-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// Dizindeki bütün log dosyalarının birleşik metni.
    fn read_all_logs(dir: &Path) -> String {
        let mut out = String::new();
        for i in 0..=KEEP_ROTATED + 1 {
            if let Ok(t) = std::fs::read_to_string(log_path(dir, i)) {
                out.push_str(&t);
            }
        }
        out
    }

    /// Her satırın ilk sözcüğü (zaman damgası / `unix=`) atılır: rastgele nanosaniye
    /// basamakları sayısal kanaryalarla (port) yanlışlıkla eşleşmesin.
    fn without_timestamps(text: &str) -> String {
        text.lines()
            .map(|l| l.split_once(' ').map_or("", |(_, rest)| rest))
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    /// Bir bayt dizisinin bulunabilecek bütün düz biçimleri (onaltılık, büyük harf, `Debug`
    /// listesi). 4 bayttan kısa diziler yanlış pozitif verir; çağıranlar uzun dizi kullanır.
    fn byte_forms(bytes: &[u8]) -> Vec<String> {
        let dbg = format!("{bytes:?}");
        vec![
            hex(bytes),
            hex(bytes).to_uppercase(),
            dbg.trim_start_matches('[').trim_end_matches(']').to_owned(),
        ]
    }

    /// Kanaryalar: sahte sır/anahtar/davet/IP değerleri ve bunların aranacak düz biçimleri.
    struct Canaries {
        needles: Vec<(&'static str, String)>,
    }

    impl Canaries {
        fn first_hit(&self, text: &str) -> Option<(&'static str, String)> {
            self.needles
                .iter()
                .find(|(_, n)| !n.is_empty() && text.contains(n.as_str()))
                .cloned()
        }
    }

    const IP4: &str = "203.0.113.77";
    const PORT4: u16 = 45_678;
    const IP6: &str = "2001:db8:5eed::77";
    const PORT6: u16 = 47_123;
    const SECRET_TEXT: &str = "SV-SECRET-CANARY-hunter2-7d1f";

    /// Her düzeyde, kendi hedefimizden, redakte eden tiplerle olay üretir; üçüncü taraf
    /// hedeflerden ise ham değerlerle (bu satırlar süzgeçte düşmeli).
    fn emit_everything(c: &mut Canaries) {
        let identity = Identity::generate().unwrap();
        let pk: PublicKey = identity.public_key();
        let v4: SocketAddr = format!("{IP4}:{PORT4}").parse().unwrap();
        let v6: SocketAddr = format!("[{IP6}]:{PORT6}").parse().unwrap();
        let mut list = CandidateList::default();
        list.push(Candidate::new(v4).unwrap()).unwrap();
        list.push(Candidate::new(v6).unwrap()).unwrap();
        let (host, code) = HostInvite::create(
            pk,
            list,
            Duration::from_secs(300),
            1_900_000_000,
            Instant::now(),
        )
        .unwrap();
        let invite_text = code.encode();
        let secret = SecretBytes::new([0xA7u8; 32]);
        let secret_str = SecretString::new(SECRET_TEXT.to_owned());
        let sid = *code.session_id();
        let leg = LegId::from_bytes([0x5Cu8; sv_core::net::LEG_ID_LEN]);
        let tag = AuthTag::from_bytes([0x3Eu8; sv_core::net::AUTH_TAG_LEN]);
        let sas = SasWords::new([1031, 1777, 1999, 2027]).unwrap();
        let peer4 = PeerAddr::new(v4);
        let peer6 = PeerAddr::new(v6);
        let raw_ip = Redacted::new(v4);
        let raw_ip6 = Redacted::new(v6);

        c.needles
            .push(("davet metni", invite_text.expose().to_owned()));
        // Davet metninin gövdesi (önek hariç) de aranır: kısmi sızıntı.
        let body = invite_text
            .expose()
            .get(8..40)
            .unwrap_or_default()
            .to_owned();
        c.needles.push(("davet metni gövdesi", body));
        for f in byte_forms(pk.as_bytes()) {
            c.needles.push(("açık anahtar", f));
        }
        for f in byte_forms(code.secret().expose()) {
            c.needles.push(("davet sırrı", f));
        }
        for f in byte_forms(sid.as_bytes()) {
            c.needles.push(("oturum kimliği", f));
        }
        for f in byte_forms(secret.expose()) {
            c.needles.push(("sır baytları", f));
        }
        for f in byte_forms(leg.as_bytes()) {
            c.needles.push(("bacak kimliği", f));
        }
        for f in byte_forms(tag.as_bytes()) {
            c.needles.push(("auth etiketi", f));
        }
        c.needles.push(("sır metni", SECRET_TEXT.to_owned()));
        c.needles
            .push(("SAS indeksleri", "1031, 1777, 1999, 2027".to_owned()));
        c.needles.push(("IPv4", IP4.to_owned()));
        c.needles.push(("IPv4 port", PORT4.to_string()));
        c.needles.push(("IPv6", IP6.to_owned()));
        // T024: kısmi, açılmış, büyük harfli ve bayt biçimleri de aranır.
        c.needles.push(("IPv6 parçası", "5eed".to_owned()));
        c.needles.push(("IPv6 parçası (büyük)", "5EED".to_owned()));
        if let IpAddr::V6(ip) = v6.ip() {
            for f in byte_forms(&ip.octets()) {
                c.needles.push(("IPv6 baytları", f));
            }
        }
        c.needles.push(("IPv6 port", PORT6.to_string()));

        macro_rules! at_every_level {
            ($($arg:tt)*) => {{
                tracing::error!(target: "sv_app", $($arg)*);
                tracing::warn!(target: "sv_app", $($arg)*);
                tracing::info!(target: "sv_app", $($arg)*);
                tracing::debug!(target: "sv_app", $($arg)*);
                tracing::trace!(target: "sv_app", $($arg)*);
            }};
        }
        at_every_level!(
            invite = ?code,
            text = ?invite_text,
            host = ?host,
            identity = ?identity,
            pk = ?pk,
            sid = ?sid,
            leg = ?leg,
            tag = ?tag,
            sas = ?sas,
            secret = ?secret,
            secret_str = ?secret_str,
            "canary: redacting types via Debug"
        );
        at_every_level!(
            peer4 = %peer4,
            peer6 = %peer6,
            raw_ip = %raw_ip,
            "canary: addresses via Display {} {} {}",
            peer4,
            peer6,
            raw_ip
        );
        at_every_level!(peer4 = ?peer4, peer6 = ?peer6, raw_ip = ?raw_ip, "canary: Debug");
        // T024: IPv6 durumu loglanabilir (adres taşımaz); adresin kendisi redaktedir.
        at_every_level!(
            raw_ip6 = ?raw_ip6,
            manual = ?sv_engine::session::parse_internet_address_with(&v6.to_string(), true),
            state = ?sv_net::transport::Ipv6State::Active,
            "canary: ipv6"
        );
        // Span alanları da aynı katmandan geçer.
        let span = tracing::info_span!(target: "sv_app", "canary_span", peer = %peer4, k = ?pk);
        span.in_scope(|| tracing::info!(target: "sv_app", "canary: in span"));

        // Üçüncü taraf hedefler ham değer yazsa bile (ör. quinn_udp sendmsg uyarısı) süzgeçte
        // düşer.
        for target_line in [IP4, IP6, SECRET_TEXT, invite_text.expose()] {
            tracing::error!(target: "quinn_udp", "sendmsg error: dst {target_line}");
            tracing::warn!(target: "quinn_proto::connection", "{target_line}");
            tracing::info!(target: "rustls::client", "{target_line}");
            tracing::debug!(target: "wasapi", "{target_line}");
        }
        // Kontrol satırı: yakalama gerçekten çalışıyor (yoksa kanarya bir şey kanıtlamaz).
        tracing::trace!(target: "sv_app", "canary-capture-check-trace");
        tracing::error!(target: "sv_app", "canary-capture-check-error");
    }

    /// T013 log kanaryası: ürün abonesi (süzgeç + dosya yazıcısı), TRACE düzeyi; sahte sır,
    /// anahtar, davet ve IP değerleri redakte eden tiplerle ve üçüncü taraf hedeflerden ham
    /// olarak enjekte edilir; hiçbir log dosyasında görünmemelidir.
    #[test]
    fn log_canary_no_secret_key_invite_or_ip_at_any_level() {
        let dir = temp_dir("canary");
        let file = Arc::new(RotatingFile::open(&dir, MAX_FILE_BYTES, KEEP_ROTATED).unwrap());
        let sub = subscriber(LogWriter(file.clone()), LevelFilter::TRACE);
        let mut c = Canaries {
            needles: Vec::new(),
        };
        tracing::subscriber::with_default(sub, || emit_everything(&mut c));
        drop(file);
        let log = read_all_logs(&dir);
        let _ = std::fs::remove_dir_all(&dir);

        assert!(
            log.contains("canary-capture-check-trace"),
            "TRACE yok:\n{log}"
        );
        assert!(
            log.contains("canary-capture-check-error"),
            "ERROR yok:\n{log}"
        );
        for level in ["ERROR", "WARN", "INFO", "DEBUG", "TRACE"] {
            assert!(
                log.lines()
                    .any(|l| l.contains(level) && l.contains("redacting types")),
                "{level} düzeyinde kanarya olayı yazılmadı:\n{log}"
            );
        }
        assert!(log.contains("[REDACTED]"), "redakte işareti yok:\n{log}");
        assert!(
            !log.contains("quinn_udp"),
            "üçüncü taraf hedef yazıldı:\n{log}"
        );
        if let Some((what, needle)) = c.first_hit(&without_timestamps(&log)) {
            panic!("KANARYA SIZDI: {what} ({needle}) log dosyasında:\n{log}");
        }
        // Dişler: denetleyici gerçekten yakalar.
        assert!(c.first_hit(&format!("x {IP4} y")).is_some());
        assert!(c.first_hit(&format!("x [{IP6}]:1 y")).is_some());
        assert!(c.first_hit(SECRET_TEXT).is_some());
        assert!(log.contains("canary: ipv6"), "IPv6 olayı yazılmadı:\n{log}");
        println!(
            "log kanaryası: {} B log, {} kanarya biçimi, sızıntı yok",
            log.len(),
            c.needles.len()
        );
    }

    /// Döndürme: dosya sınırı aşılınca kaydırılır; en çok `keep` eski dosya kalır; en yeni
    /// kayıt etkin dosyadadır, en eskisi atılır.
    #[test]
    fn rotation_bounds_files_and_size() {
        let dir = temp_dir("rotate");
        let max = 256u64;
        let keep = 2usize;
        let f = RotatingFile::open(&dir, max, keep).unwrap();
        for i in 0..200 {
            (&f).write_all(format!("line-{i:04} ................................\n").as_bytes())
                .unwrap();
        }
        (&f).flush().unwrap();
        let line_len = "line-0000 ................................\n".len() as u64;
        for i in 0..=keep {
            let p = log_path(&dir, i);
            let len = std::fs::metadata(&p).unwrap().len();
            assert!(len <= max, "{} uzunluk {len} > {max}", p.display());
            assert!(len >= line_len, "{} boş", p.display());
        }
        assert!(!log_path(&dir, keep + 1).exists(), "fazla eski dosya kaldı");
        let newest = std::fs::read_to_string(log_path(&dir, 0)).unwrap();
        assert!(newest.contains("line-0199"), "{newest}");
        let all = read_all_logs(&dir);
        assert!(!all.contains("line-0000"), "en eski kayıt atılmadı");
        // Yeniden açılış: var olan boyut sayılır, sınır korunur.
        drop(f);
        let f = RotatingFile::open(&dir, max, keep).unwrap();
        for i in 200..210 {
            (&f).write_all(format!("line-{i:04} ................................\n").as_bytes())
                .unwrap();
        }
        for i in 0..=keep {
            assert!(std::fs::metadata(log_path(&dir, i)).unwrap().len() <= max);
        }
        drop(f);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Döndürmeden sonra etkin dosya açılamazsa log yeniden başlatılana kadar kapalı kalmaz:
    /// sınırlı geri sayımla (1, 2, 4 … [`MAX_REOPEN_BACKOFF`] kayıt) yeniden denenir.
    #[test]
    fn reopen_after_failed_rotation_is_retried_with_bounded_backoff() {
        let dir = temp_dir("reopen");
        let f = RotatingFile::open(&dir, 128, 1).unwrap();
        let rec = |i: usize| format!("rec-{i:05} ................................\n");
        assert_eq!(rec(0).len(), 43);
        // Döndürmedeki açma + sonraki iki yeniden deneme başarısız olur.
        f.state.lock().unwrap().fail_next_opens = 3;
        for i in 0..=12 {
            (&f).write_all(rec(i).as_bytes()).unwrap();
        }
        (&f).flush().unwrap();
        {
            let st = f.state.lock().unwrap();
            assert!(st.file.is_some(), "dosya yeniden açılmadı");
            assert_eq!(st.reopen_backoff, 0);
            assert_eq!(st.fail_next_opens, 0);
        }
        // 0, 1 yazıldı; 2 döndürmeyi tetikledi (açma başarısız, bekleme 1); 3 atlandı; 4'te
        // deneme başarısız (bekleme 2); 5-6 atlandı; 7'de başarısız (bekleme 4); 8-11
        // atlandı; 12'de dosya (ekleme kipinde) açıldı.
        let old = std::fs::read_to_string(log_path(&dir, 1)).unwrap();
        assert!(
            old.contains("rec-00000") && old.contains("rec-00001"),
            "{old}"
        );
        let all = read_all_logs(&dir);
        for lost in 2..12 {
            assert!(
                !all.contains(&format!("rec-{lost:05}")),
                "{lost} yazılmamalıydı:\n{all}"
            );
        }
        let active = std::fs::read_to_string(log_path(&dir, 0)).unwrap();
        assert_eq!(active, rec(12), "yeniden açılınca ilk kayıt yok");
        // Sonra olağan yazma ve döndürme sürer.
        for i in 13..40 {
            (&f).write_all(rec(i).as_bytes()).unwrap();
        }
        assert!(
            std::fs::read_to_string(log_path(&dir, 0))
                .unwrap()
                .contains("rec-00039")
        );

        // Kalıcı hata: deneme sayısı sınırlı (kayıt başına en çok bir), geri sayım sınırı aşmaz.
        {
            let mut st = f.state.lock().unwrap();
            st.file = None;
            st.fail_next_opens = u32::MAX;
        }
        let records = 1000u32;
        for i in 0..records {
            (&f).write_all(rec(100 + i as usize).as_bytes()).unwrap();
            assert!(f.state.lock().unwrap().reopen_skip <= MAX_REOPEN_BACKOFF);
        }
        let attempts = u32::MAX - f.state.lock().unwrap().fail_next_opens;
        assert!(
            attempts >= records / (MAX_REOPEN_BACKOFF + 1) && attempts <= 30,
            "deneme sayısı {attempts}"
        );
        // Hata geçince en çok MAX_REOPEN_BACKOFF + 1 kayıt içinde yeniden açılır.
        f.state.lock().unwrap().fail_next_opens = 0;
        let mut reopened_at = None;
        for i in 0..=MAX_REOPEN_BACKOFF as usize {
            (&f).write_all(rec(5000 + i).as_bytes()).unwrap();
            if f.state.lock().unwrap().file.is_some() {
                reopened_at = Some(i);
                break;
            }
        }
        assert!(reopened_at.is_some(), "sınır içinde yeniden açılmadı");
        drop(f);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Panik yolu (`try_write_record`, `panic_sink`) yazıcı kilidi başka bir thread'deyken
    /// BLOKLAMAZ: satır atlanır ve hemen döner; kilit bırakılınca yine yazar.
    #[test]
    fn panic_path_does_not_block_while_writer_lock_is_held() {
        use std::sync::mpsc;
        let dir = temp_dir("trylock");
        let f = Arc::new(RotatingFile::open(&dir, MAX_FILE_BYTES, KEEP_ROTATED).unwrap());
        let (locked_tx, locked_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel::<()>();
        let holder = {
            let f = f.clone();
            std::thread::spawn(move || {
                let _guard = f.state.lock().unwrap();
                locked_tx.send(()).unwrap();
                let _ = release_rx.recv();
            })
        };
        locked_rx.recv().unwrap();

        // Ürün panik kancasının yazdığı yer (süreç geneli; bu test ikilisinde yalnız bu test
        // kurar — panik kanarya testi alt süreçte koşar).
        assert!(
            PANIC_LOG.set(f.clone()).is_ok(),
            "PANIC_LOG başka bir test tarafından kurulmuş"
        );
        let (done_tx, done_rx) = mpsc::channel();
        let f2 = f.clone();
        let worker = std::thread::spawn(move || {
            let direct = f2.try_write_record(b"panic-line-while-locked\n");
            panic_sink(&PanicReport {
                file: "src/locked.rs".to_owned(),
                line: 1,
                column: 1,
                thread: Some("sv-locked".to_owned()),
            });
            done_tx.send(direct).unwrap();
        });
        let got = done_rx.recv_timeout(Duration::from_secs(5));
        release_tx.send(()).unwrap();
        holder.join().unwrap();
        worker.join().unwrap();
        assert_eq!(
            got,
            Ok(false),
            "panik yolu kilit tutulurken blokladı ya da yazdı"
        );

        assert!(f.try_write_record(b"panic-line-after-release\n"));
        let log = read_all_logs(&dir);
        let _ = std::fs::remove_dir_all(&dir);
        assert!(!log.contains("panic-line-while-locked"), "{log}");
        assert!(!log.contains("src/locked.rs"), "{log}");
        assert!(log.contains("panic-line-after-release"), "{log}");
    }

    #[test]
    fn panic_line_has_no_payload_fields() {
        let r = PanicReport {
            file: "src/x.rs".to_owned(),
            line: 7,
            column: 3,
            thread: Some("sv-tx".to_owned()),
        };
        let l = panic_line(&r);
        assert!(l.contains("src/x.rs:7:3"), "{l}");
        assert!(l.contains("thread sv-tx"), "{l}");
        assert!(l.contains("payload redacted"), "{l}");
        assert!(l.ends_with('\n'));
    }

    const CHILD_ENV: &str = "SV_APP_PANIC_CANARY_DIR";

    /// Alt süreçte koşan yarı: ürün panik kancasını kurar ve kanarya yüklü iki panik üretir
    /// (adlı thread + ana test thread'i `catch_unwind` ile). Doğrudan çalıştırılırsa
    /// (ortam değişkeni yoksa) hiçbir şey yapmaz.
    #[test]
    #[ignore = "yalnız panic_hook_output_has_no_canary tarafından alt süreçte çalıştırılır"]
    fn panic_canary_child() {
        let Some(dir) = std::env::var_os(CHILD_ENV) else {
            return;
        };
        let dir = PathBuf::from(dir);
        let file = Arc::new(RotatingFile::open(&dir, MAX_FILE_BYTES, KEEP_ROTATED).unwrap());
        install_panic_hook(Some(file.clone()));
        let _ = tracing::subscriber::set_global_default(subscriber(
            LogWriter(file),
            LevelFilter::TRACE,
        ));
        let secret = SecretString::new(SECRET_TEXT.to_owned());
        let joined = std::thread::Builder::new()
            .name("sv-canary-panic".to_owned())
            .spawn(move || {
                if !secret.is_empty() {
                    panic!(
                        "{} {IP4}:{PORT4} [{IP6}]:{PORT6} {SECRET_TEXT}",
                        secret.expose()
                    );
                }
            })
            .unwrap()
            .join();
        assert!(joined.is_err());
        let r = std::panic::catch_unwind(|| {
            let v: Option<&str> = std::hint::black_box(None);
            v.expect(SECRET_TEXT);
        });
        assert!(r.is_err());
        tracing::info!(target: "sv_app", "panic-child-done");
    }

    /// Panik kancası çıktısı (log dosyası + stderr + stdout) kanarya içermez; konum ve
    /// thread adı yazılır. Kanca süreç geneli olduğundan alt süreçte koşar.
    #[test]
    fn panic_hook_output_has_no_canary() {
        let dir = temp_dir("panic");
        let out = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "applog::tests::panic_canary_child",
                "--ignored",
                "--nocapture",
                "--test-threads=1",
            ])
            .env(CHILD_ENV, &dir)
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&out.stdout);
        let stderr = String::from_utf8_lossy(&out.stderr);
        let log = read_all_logs(&dir);
        let _ = std::fs::remove_dir_all(&dir);
        assert!(out.status.success(), "{stdout}\n{stderr}");
        assert!(stdout.contains("1 passed"), "{stdout}");
        assert!(log.contains("panic-child-done"), "log yazılmadı:\n{log}");
        let panics: Vec<&str> = log
            .lines()
            .filter(|l| l.contains("sv_app::panic"))
            .collect();
        assert_eq!(panics.len(), 2, "{log}");
        assert!(
            panics.iter().any(|l| l.contains("thread sv-canary-panic")),
            "{log}"
        );
        assert!(panics.iter().all(|l| l.contains("applog.rs")), "{log}");
        let log_body = without_timestamps(&log);
        for (name, text) in [
            ("log", &log_body),
            ("stdout", &stdout.to_string()),
            ("stderr", &stderr.to_string()),
        ] {
            for needle in [
                SECRET_TEXT,
                "hunter2",
                IP4,
                IP6,
                &PORT4.to_string(),
                &PORT6.to_string(),
            ] {
                assert!(!text.contains(needle), "{name} içinde {needle}:\n{text}");
            }
        }
    }
}
