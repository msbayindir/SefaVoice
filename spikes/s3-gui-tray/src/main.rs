//! T000/S3 — eframe/egui + tray yaşam döngüsü spike'ı (atılabilir kod; ürüne taşınmaz).
//!
//! Bir süreç = bir (renderer, mod) ölçümü. Zaman çizelgesi:
//!   0 s           pencere görünür, request_repaint_after(250 ms) (ADR-007)
//!   --warm        moda geç: visible | minimized | hidden | hidden-quiet | destroyed
//!   +--settle     ölçüm penceresi başlar (GetProcessTimes + ui/logic sayaçları)
//!   +--measure    ölçüm biter, sonuç yazılır
//!   (--restore)   tray tıklaması SİMÜLE edilir (gerçek tıklamayla aynı işleyici) → geri getirme süresi
//!   sonra         pencere kapatılır, süreç çıkar. Bekçi (watchdog) --timeout sonunda süreci sonlandırır.
//!
//! --manual: simülasyon yok; gerçek tray tıklaması beklenir (--timeout'a kadar).
//!
//! Örnek: s3-gui-tray --renderer glow --mode hidden --measure 60 --restore

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicU8, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use eframe::egui;
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};

// ---------------------------------------------------------------------------
// Paylaşılan durum
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Mode {
    Visible,
    Minimized,
    Hidden,
    /// Gizle + uygulama gizliyken kendi yeniden çizim isteğini durdurur (ADR-007 kuralı).
    HiddenQuiet,
    Destroyed,
}

// Faz: 0=warm 1=modda 2=geri-getir 3=çık
const PH_WARM: u8 = 0;
const PH_IN_MODE: u8 = 1;
const PH_RESTORE: u8 = 2;
const PH_EXIT: u8 = 3;

struct Shared {
    phase: AtomicU8,
    ui_calls: AtomicU64,
    logic_calls: AtomicU64,
    pump_wakes: AtomicU64,
    restore_requested_at_us: AtomicU64, // süreç başlangıcından µs
    first_ui_after_restore_us: AtomicU64,
    restore_source: AtomicU32, // 0 yok, 1 simüle, 2 gerçek tray
    tray_events: AtomicU64,
    ctx: Mutex<Option<egui::Context>>,
    main_tid: AtomicU32,
    window_alive: AtomicBool,
    t0: Instant,
}

impl Shared {
    fn now_us(&self) -> u64 {
        self.t0.elapsed().as_micros() as u64
    }
    fn wake_ui(&self) {
        if let Ok(g) = self.ctx.lock() {
            if let Some(c) = g.as_ref() {
                c.request_repaint();
            }
        }
        // Pencere yokken (destroyed) ana thread kendi mesaj pompasında bekler: uyandır.
        let tid = self.main_tid.load(Ordering::SeqCst);
        if tid != 0 {
            use windows_sys::Win32::UI::WindowsAndMessaging::{PostThreadMessageW, WM_APP};
            // SAFETY: Geçerli bir thread kimliğine parametresiz uygulama mesajı gönderir;
            // thread'in mesaj kuyruğu yoksa çağrı yalnızca başarısız olur.
            unsafe {
                PostThreadMessageW(tid, WM_APP, 0, 0);
            }
        }
    }
    /// Gerçek tray tıklaması ve simülasyon aynı yolu kullanır.
    fn request_restore(&self, source: u32) {
        if self.restore_requested_at_us.load(Ordering::SeqCst) == 0 {
            self.restore_requested_at_us
                .store(self.now_us().max(1), Ordering::SeqCst);
            self.restore_source.store(source, Ordering::SeqCst);
        }
        self.phase.store(PH_RESTORE, Ordering::SeqCst);
        self.wake_ui();
    }
}

fn cpu_time_100ns() -> u64 {
    use windows_sys::Win32::Foundation::FILETIME;
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};
    let z = FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    };
    let (mut c, mut e, mut k, mut u) = (z, z, z, z);
    // SAFETY: GetCurrentProcess sözde tanıtıcısı her zaman geçerlidir; çıktı işaretçileri yerel değişkenlere.
    unsafe {
        GetProcessTimes(GetCurrentProcess(), &mut c, &mut e, &mut k, &mut u);
    }
    let f = |t: FILETIME| ((t.dwHighDateTime as u64) << 32) | t.dwLowDateTime as u64;
    f(k) + f(u)
}

/// Bu sürece ait üst düzey pencerelerin gerçek Win32 durumu (eframe'in kendi
/// görünürlük bilgisinden bağımsız doğrulama). tray-icon'un gizli yardımcı pencereleri
/// de `total` içinde sayılır; görünür olanlar `visible`, simge durumundakiler `iconic`.
#[derive(Default)]
struct WinCount {
    pid: u32,
    total: u32,
    visible: u32,
    iconic: u32,
}

unsafe extern "system" fn enum_own_windows(
    hwnd: windows_sys::Win32::Foundation::HWND,
    lparam: windows_sys::Win32::Foundation::LPARAM,
) -> windows_sys::core::BOOL {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetWindowThreadProcessId, IsIconic, IsWindowVisible,
    };
    // SAFETY: `lparam`, `own_windows` içinde EnumWindows çağrısı süresince yaşayan
    // `WinCount`'a işaret eder; EnumWindows geri çağrıyı eşzamanlı olarak yapar.
    let c = unsafe { &mut *(lparam as *mut WinCount) };
    let mut pid = 0u32;
    // SAFETY: `hwnd` EnumWindows'tan gelen geçerli tanıtıcı; çıktı işaretçisi yerel.
    unsafe {
        GetWindowThreadProcessId(hwnd, &mut pid);
        if pid == c.pid {
            c.total += 1;
            if IsWindowVisible(hwnd) != 0 {
                c.visible += 1;
            }
            if IsIconic(hwnd) != 0 {
                c.iconic += 1;
            }
        }
    }
    1
}

fn own_windows() -> String {
    use windows_sys::Win32::UI::WindowsAndMessaging::EnumWindows;
    let mut c = WinCount {
        pid: std::process::id(),
        ..Default::default()
    };
    // SAFETY: geri çağrı yalnızca `c`'yi değiştirir; `c` çağrı boyunca yaşar.
    unsafe {
        EnumWindows(Some(enum_own_windows), &mut c as *mut WinCount as isize);
    }
    format!(
        "win32_windows(total/visible/iconic)={}/{}/{}",
        c.total, c.visible, c.iconic
    )
}

// ---------------------------------------------------------------------------
// eframe uygulaması
// ---------------------------------------------------------------------------

struct App {
    sh: Arc<Shared>,
    mode: Mode,
    applied_phase: u8,
    /// Uygulama pencereyi kendisi gizledi mi (Visible(false) gönderildi, henüz geri getirilmedi).
    self_hidden: bool,
}

impl eframe::App for App {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.sh.logic_calls.fetch_add(1, Ordering::Relaxed);
        let ph = self.sh.phase.load(Ordering::SeqCst);
        if ph != self.applied_phase {
            self.applied_phase = ph;
            match ph {
                PH_IN_MODE => match self.mode {
                    Mode::Visible => {}
                    Mode::Minimized => {
                        ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true))
                    }
                    Mode::Hidden | Mode::HiddenQuiet => {
                        self.self_hidden = true;
                        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false))
                    }
                    Mode::Destroyed => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
                },
                PH_RESTORE => {
                    self.self_hidden = false;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
                    ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                    ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                }
                PH_EXIT => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
                _ => {}
            }
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let n = self.sh.ui_calls.fetch_add(1, Ordering::Relaxed);
        let req = self.sh.restore_requested_at_us.load(Ordering::SeqCst);
        if req != 0 && self.sh.first_ui_after_restore_us.load(Ordering::SeqCst) == 0 {
            self.sh
                .first_ui_after_restore_us
                .store(self.sh.now_us().max(1), Ordering::SeqCst);
        }
        ui.heading("SefaVoice S3 spike");
        ui.label(format!(
            "ui calls: {n}  logic calls: {}  mode: {:?}",
            self.sh.logic_calls.load(Ordering::Relaxed),
            self.mode
        ));
        ui.label("Tray ikonuna sol tıklama pencereyi geri getirir.");
        // ADR-007: görünürken 250 ms'de bir yeniden çizim. eframe 0.38'de SW_HIDE ile gizlenmiş
        // pencere "görünür" sayılır (ViewportInfo::visible yalnızca minimized/occluded'a bakar),
        // bu yüzden HiddenQuiet modunda gizliyken istek uygulama tarafından kesilir.
        if !(self.mode == Mode::HiddenQuiet && self.self_hidden) {
            ui.ctx().request_repaint_after(Duration::from_millis(250));
        }
    }
}

// ---------------------------------------------------------------------------
// Ana akış
// ---------------------------------------------------------------------------

struct Args(Vec<String>);
impl Args {
    fn val(&self, k: &str) -> Option<&str> {
        self.0
            .iter()
            .position(|a| a == k)
            .and_then(|i| self.0.get(i + 1))
            .map(|s| s.as_str())
    }
    fn has(&self, k: &str) -> bool {
        self.0.iter().any(|a| a == k)
    }
    fn num(&self, k: &str, d: u64) -> u64 {
        self.val(k).and_then(|v| v.parse().ok()).unwrap_or(d)
    }
}

fn make_icon() -> Icon {
    let (w, h) = (16u32, 16u32);
    let mut rgba = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h {
        for x in 0..w {
            let edge = x == 0 || y == 0 || x == w - 1 || y == h - 1;
            rgba.extend_from_slice(if edge {
                &[255, 255, 255, 255]
            } else {
                &[30, 120, 220, 255]
            });
        }
    }
    Icon::from_rgba(rgba, w, h).expect("icon")
}

fn run_window(
    sh: &Arc<Shared>,
    renderer: eframe::Renderer,
    mode: Mode,
    applied_phase: u8,
) -> Result<(), String> {
    let opts = eframe::NativeOptions {
        renderer,
        run_and_return: true,
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([360.0, 160.0])
            .with_title("SefaVoice S3 spike"),
        ..Default::default()
    };
    let sh2 = sh.clone();
    sh.window_alive.store(true, Ordering::SeqCst);
    let r = eframe::run_native(
        "SefaVoice S3 spike",
        opts,
        Box::new(move |cc| {
            if let Ok(mut g) = sh2.ctx.lock() {
                *g = Some(cc.egui_ctx.clone());
            }
            // Hangi grafik yığını kullanılıyor (donanım / yazılım WARP / GDI)? Yalnızca bilgi.
            if let Some(gl) = cc.gl.as_ref() {
                use eframe::glow::HasContext;
                // SAFETY: GL bağlamı eframe tarafından bu thread'de güncel yapılmış durumda;
                // glGetString yalnızca sabit dizgi okur.
                let (vendor, rend, ver) = unsafe {
                    (
                        gl.get_parameter_string(eframe::glow::VENDOR),
                        gl.get_parameter_string(eframe::glow::RENDERER),
                        gl.get_parameter_string(eframe::glow::VERSION),
                    )
                };
                println!("GL: vendor={vendor} renderer={rend} version={ver}");
            }
            if let Some(rs) = cc.wgpu_render_state.as_ref() {
                println!("WGPU adapter: {:?}", rs.adapter.get_info());
            }
            Ok(Box::new(App {
                sh: sh2.clone(),
                mode,
                applied_phase,
                self_hidden: false,
            }))
        }),
    );
    sh.window_alive.store(false, Ordering::SeqCst);
    if let Ok(mut g) = sh.ctx.lock() {
        *g = None;
    }
    r.map_err(|e| format!("run_native: {e}"))
}

/// Pencere yokken ana thread'in Win32 mesaj pompası (tray mesajları için). Yoklama yok:
/// MsgWaitForMultipleObjects(INFINITE) yalnızca mesaj geldiğinde uyanır.
fn pump_until(sh: &Shared, until_phase_at_least: u8) {
    use windows_sys::Win32::System::Threading::INFINITE;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        DispatchMessageW, MsgWaitForMultipleObjects, PeekMessageW, TranslateMessage, MSG,
        PM_REMOVE, QS_ALLINPUT,
    };
    loop {
        // SAFETY: MSG yerel ve sıfırlanmış; Peek/Translate/Dispatch standart pompa kullanımı.
        unsafe {
            let mut msg: MSG = std::mem::zeroed();
            while PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        if sh.phase.load(Ordering::SeqCst) >= until_phase_at_least {
            return;
        }
        // SAFETY: Tanıtıcı dizisi boş (0, null); yalnızca thread mesaj kuyruğunu bekler.
        unsafe {
            MsgWaitForMultipleObjects(0, std::ptr::null(), 0, INFINITE, QS_ALLINPUT);
        }
        sh.pump_wakes.fetch_add(1, Ordering::Relaxed);
    }
}

fn parse_mode(s: &str) -> Mode {
    match s {
        "visible" => Mode::Visible,
        "minimized" => Mode::Minimized,
        "destroyed" => Mode::Destroyed,
        "hidden-quiet" => Mode::HiddenQuiet,
        _ => Mode::Hidden,
    }
}

fn main() {
    let a = Args(std::env::args().skip(1).collect());
    let renderer = match a.val("--renderer").unwrap_or("glow") {
        "wgpu" => eframe::Renderer::Wgpu,
        _ => eframe::Renderer::Glow,
    };
    let mode = parse_mode(a.val("--mode").unwrap_or("hidden"));
    let warm = a.num("--warm", 3);
    let settle = a.num("--settle", 3);
    let measure = a.num("--measure", 60);
    let restore = a.has("--restore");
    let manual = a.has("--manual");
    let timeout = a.num(
        "--timeout",
        warm + settle + measure + 30 + if manual { 120 } else { 0 },
    );

    // Bekçi: süreç asla asılı kalmaz.
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(timeout));
        println!("WATCHDOG: {timeout} s doldu, süreç sonlandırılıyor");
        std::process::exit(3);
    });

    let sh = Arc::new(Shared {
        phase: AtomicU8::new(PH_WARM),
        ui_calls: AtomicU64::new(0),
        logic_calls: AtomicU64::new(0),
        pump_wakes: AtomicU64::new(0),
        restore_requested_at_us: AtomicU64::new(0),
        first_ui_after_restore_us: AtomicU64::new(0),
        restore_source: AtomicU32::new(0),
        tray_events: AtomicU64::new(0),
        ctx: Mutex::new(None),
        main_tid: AtomicU32::new(0),
        window_alive: AtomicBool::new(false),
        t0: Instant::now(),
    });
    // SAFETY: Parametresiz Win32 çağrısı.
    let tid = unsafe { windows_sys::Win32::System::Threading::GetCurrentThreadId() };
    sh.main_tid.store(tid, Ordering::SeqCst);

    println!(
        "s3-gui-tray eframe=0.38.0 tray-icon=0.28.0 renderer={renderer:?} mode={mode:?} warm={warm}s settle={settle}s measure={measure}s restore={restore} manual={manual} pid={}",
        std::process::id()
    );

    // Tray: ana (winit) thread'de oluşturulur; mesajları aynı thread'in pompasıyla gelir.
    let tray = TrayIconBuilder::new()
        .with_tooltip("SefaVoice S3 spike")
        .with_icon(make_icon())
        .build();
    let _tray = match tray {
        Ok(t) => {
            println!("tray: OK");
            Some(t)
        }
        Err(e) => {
            println!("tray: FAILED {e}");
            None
        }
    };
    {
        let sh = sh.clone();
        TrayIconEvent::set_event_handler(Some(move |ev: TrayIconEvent| {
            sh.tray_events.fetch_add(1, Ordering::Relaxed);
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = ev
            {
                println!("TRAY: gerçek sol tıklama alındı");
                sh.request_restore(2);
            }
        }));
    }

    // Denetleyici thread: zaman çizelgesi ve ölçüm. (Gerçek üründe motor thread'inin
    // UI'yı uyandırmasına denk; ölçüm penceresi içinde hiç uyandırma yapmaz.)
    {
        let sh = sh.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(warm));
            sh.phase.store(PH_IN_MODE, Ordering::SeqCst);
            sh.wake_ui();
            std::thread::sleep(Duration::from_secs(settle));
            let win_start = own_windows();
            let (c0, w0) = (cpu_time_100ns(), Instant::now());
            let (u0, l0, p0) = (
                sh.ui_calls.load(Ordering::Relaxed),
                sh.logic_calls.load(Ordering::Relaxed),
                sh.pump_wakes.load(Ordering::Relaxed),
            );
            println!(
                "MEASURE_START t={:.1}s {win_start}",
                sh.t0.elapsed().as_secs_f64()
            );
            std::thread::sleep(Duration::from_secs(measure));
            let (c1, w1) = (cpu_time_100ns(), Instant::now());
            println!("MEASURE_END {}", own_windows());
            let (u1, l1, p1) = (
                sh.ui_calls.load(Ordering::Relaxed),
                sh.logic_calls.load(Ordering::Relaxed),
                sh.pump_wakes.load(Ordering::Relaxed),
            );
            let wall = (w1 - w0).as_secs_f64();
            let cpu = (c1 - c0) as f64 / 1e7;
            println!(
                "RESULT renderer={renderer:?} mode={mode:?} wall={wall:.1}s cpu={cpu:.3}s => {:.3}% of one core; ui_calls={} ({:.2}/s) logic_calls={} ({:.2}/s) pump_wakes={} window_alive={}",
                100.0 * cpu / wall,
                u1 - u0,
                (u1 - u0) as f64 / wall,
                l1 - l0,
                (l1 - l0) as f64 / wall,
                p1 - p0,
                sh.window_alive.load(Ordering::SeqCst)
            );
            if restore && !manual {
                println!(
                    "RESTORE: tray tıklaması simüle ediliyor (gerçek tıklamayla aynı işleyici)"
                );
                sh.request_restore(1);
            }
            if manual {
                println!("MANUAL: şimdi tray ikonuna SOL tıklayın (bekleniyor)...");
                let t = Instant::now();
                while sh.restore_requested_at_us.load(Ordering::SeqCst) == 0
                    && t.elapsed() < Duration::from_secs(120)
                {
                    std::thread::sleep(Duration::from_millis(100));
                }
            }
            if restore || manual {
                let t = Instant::now();
                while sh.first_ui_after_restore_us.load(Ordering::SeqCst) == 0
                    && t.elapsed() < Duration::from_secs(10)
                {
                    std::thread::sleep(Duration::from_millis(5));
                }
                let req = sh.restore_requested_at_us.load(Ordering::SeqCst);
                let ui = sh.first_ui_after_restore_us.load(Ordering::SeqCst);
                let src = match sh.restore_source.load(Ordering::SeqCst) {
                    1 => "simulated",
                    2 => "REAL tray click",
                    _ => "none",
                };
                if req != 0 && ui != 0 {
                    println!(
                        "RESTORE_RESULT source={src} restore->first ui() = {:.1} ms",
                        (ui - req) as f64 / 1000.0
                    );
                } else {
                    println!("RESTORE_RESULT source={src} FAILED (req={req} first_ui={ui})");
                }
                std::thread::sleep(Duration::from_secs(2));
            }
            println!(
                "tray_events_total={}",
                sh.tray_events.load(Ordering::Relaxed)
            );
            sh.phase.store(PH_EXIT, Ordering::SeqCst);
            sh.wake_ui();
        });
    }

    // Pencere döngüsü. destroyed modunda pencere kapanır, tray için kendi pompamız döner,
    // geri getirmede pencere yeniden yaratılır.
    let mut applied = PH_WARM;
    let mut failed = false;
    loop {
        if let Err(e) = run_window(&sh, renderer, mode, applied) {
            println!("ERROR {e}");
            failed = true;
            break;
        }
        let ph = sh.phase.load(Ordering::SeqCst);
        if ph >= PH_EXIT {
            break;
        }
        if mode == Mode::Destroyed && ph == PH_IN_MODE {
            println!(
                "window destroyed; Win32 pump running (t={:.1}s)",
                sh.t0.elapsed().as_secs_f64()
            );
            pump_until(&sh, PH_RESTORE);
            if sh.phase.load(Ordering::SeqCst) >= PH_EXIT {
                break;
            }
            // PH_RESTORE: pencereyi yeniden yarat (uygulanmış faz = RESTORE, ek komut yok).
            applied = PH_RESTORE;
            continue;
        }
        // Beklenmedik kapanış (ör. kullanıcı X'e bastı)
        println!("window closed by user/OS at phase {ph}");
        break;
    }
    println!("EXIT t={:.1}s", sh.t0.elapsed().as_secs_f64());
    if failed {
        std::process::exit(2);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(v: &[&str]) -> Args {
        Args(v.iter().map(|s| s.to_string()).collect())
    }

    #[test]
    fn args_parse_values_flags_and_defaults() {
        let a = args(&["--mode", "destroyed", "--measure", "7", "--restore"]);
        assert_eq!(a.val("--mode"), Some("destroyed"));
        assert_eq!(a.num("--measure", 60), 7);
        assert_eq!(a.num("--settle", 3), 3);
        assert!(a.has("--restore"));
        assert!(!a.has("--manual"));
        // değer eksik / sayı değil -> varsayılan
        let b = args(&["--measure", "x", "--warm"]);
        assert_eq!(b.num("--measure", 60), 60);
        assert_eq!(b.num("--warm", 3), 3);
    }

    #[test]
    fn mode_parse() {
        assert_eq!(parse_mode("visible"), Mode::Visible);
        assert_eq!(parse_mode("minimized"), Mode::Minimized);
        assert_eq!(parse_mode("destroyed"), Mode::Destroyed);
        assert_eq!(parse_mode("hidden-quiet"), Mode::HiddenQuiet);
        assert_eq!(parse_mode("hidden"), Mode::Hidden);
        assert_eq!(parse_mode("bilinmeyen"), Mode::Hidden);
    }

    #[test]
    fn tray_icon_rgba_is_valid() {
        // Icon::from_rgba boyut/uzunluk tutarlılığını denetler; hata olursa make_icon panikler.
        let _icon = make_icon();
    }
}
