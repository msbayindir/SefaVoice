//! T000/S6 — Windows ses G/Ç spike'ı (atılabilir kod; ürüne taşınmaz).
//!
//! Mikrofon sesi DİSKE YAZILMAZ: yakalanan örneklerden yalnızca sayısal ölçüm
//! (seviye, zaman, sayaç) çıkarılır. Varsayılan render içeriği sessizliktir.
//!
//! Komutlar:
//!   probe [--names]
//!   matrix [--ac3]
//!   jitter --backend wasapi|cpal [--secs N] [--ac3] [--no-mmcss] [--mmcss-task NAME]
//!          [--category none|other|comm] [--raw] [--role console|comm] [--cpal-buffer N]
//!   loopback-latency --backend wasapi|cpal [--secs N] [--level-dbfs -30] [--threshold-dbfs -45]
//!          [--interval-ms 500] [--silent] [--ac3] [--cpal-buffer N] [--allow-louder]
//!   ducking-test [--secs 15] [--pref optout|default] [--category comm|other|none]

mod common;
mod cpal_io;
mod shared;
mod wasapi_io;

use common::CountingAlloc;
use wasapi::{Role, StreamCategory};
use wasapi_io::{RenderSource, StreamOpts};

#[global_allocator]
static GLOBAL: CountingAlloc = CountingAlloc;

struct Args(Vec<String>);

impl Args {
    fn has(&self, k: &str) -> bool {
        self.0.iter().any(|a| a == k)
    }
    fn val(&self, k: &str) -> Option<&str> {
        self.0
            .iter()
            .position(|a| a == k)
            .and_then(|i| self.0.get(i + 1))
            .map(|s| s.as_str())
    }
    fn num<T: std::str::FromStr>(&self, k: &str, d: T) -> T {
        self.val(k).and_then(|v| v.parse().ok()).unwrap_or(d)
    }
}

fn category(a: &Args, default: Option<StreamCategory>) -> Option<StreamCategory> {
    match a.val("--category") {
        Some("none") => None,
        Some("other") => Some(StreamCategory::Other),
        Some("comm") => Some(StreamCategory::Communications),
        _ => default,
    }
}

fn mmcss_task(a: &Args) -> Option<&'static str> {
    if a.has("--no-mmcss") {
        return None;
    }
    match a.val("--mmcss-task") {
        Some("Audio") => Some("Audio"),
        _ => Some("Pro Audio"),
    }
}

fn main() {
    let a = Args(std::env::args().skip(1).collect());
    let cmd = a.0.first().cloned().unwrap_or_default();
    // Ana thread: COM MTA (wasapi probe/matrix için).
    let hr = wasapi::initialize_mta();
    println!(
        "s6-audio-io cmd={cmd} wasapi=0.28.0 cpal=0.18.2 CoInitializeEx hr={:#x}",
        hr.0
    );
    let res: Result<(), String> = match cmd.as_str() {
        "probe" => {
            let r = wasapi_io::probe(a.has("--names"));
            println!("---- cpal view ----");
            cpal_io::probe();
            r
        }
        "matrix" => wasapi_io::matrix(a.has("--ac3")),
        "jitter" => jitter(&a),
        "loopback-latency" => loopback(&a),
        "ducking-test" => ducking(&a),
        _ => {
            println!("komut: probe | matrix | jitter | loopback-latency | ducking-test (bkz. src/main.rs başı)");
            Ok(())
        }
    };
    if let Err(e) = res {
        println!("ERROR: {e}");
        std::process::exit(1);
    }
}

/// Akış açılamadıysa (cihaz yok vb.) sıfır dolu raporu başarı gibi göstermemek için hata döner.
fn stream_ok(sh: &shared::Shared) -> Result<(), String> {
    if sh.failed.load(std::sync::atomic::Ordering::SeqCst) {
        Err("akış açılamadı (ayrıntı yukarıda: OPEN FAILED / start ERR)".into())
    } else {
        Ok(())
    }
}

fn jitter(a: &Args) -> Result<(), String> {
    let secs: u64 = a.num("--secs", 60);
    match a.val("--backend").unwrap_or("wasapi") {
        "wasapi" => {
            let opts = StreamOpts {
                role: if a.val("--role") == Some("comm") {
                    Role::Communications
                } else {
                    Role::Console
                },
                category: category(a, None),
                raw: a.has("--raw"),
                ac3_min_period: a.has("--ac3"),
                duck_pref: None,
            };
            println!("[wasapi] opts={opts:?} mmcss={:?}", mmcss_task(a));
            let sh = wasapi_io::duplex(secs, opts, mmcss_task(a), RenderSource::Silence, 0.0);
            sh.report(&format!("wasapi jitter {opts:?}"), secs);
            stream_ok(&sh)?;
        }
        "cpal" => {
            let buf = a.val("--cpal-buffer").and_then(|v| v.parse().ok());
            let sh = cpal_io::duplex(secs, buf, mmcss_task(a), 0.0, 500, 0.0)?;
            sh.report(&format!("cpal jitter buffer={buf:?}"), secs);
        }
        b => return Err(format!("bilinmeyen backend {b}")),
    }
    Ok(())
}

fn loopback(a: &Args) -> Result<(), String> {
    let secs: u64 = a.num("--secs", 10);
    let mut level: f32 = a.num("--level-dbfs", -30.0);
    if level > -30.0 && !a.has("--allow-louder") {
        println!(
            "UYARI: --level-dbfs {level} > -30; --allow-louder verilmedi, -30 dBFS kullanılıyor."
        );
        level = -30.0;
    }
    if level > -6.0 {
        level = -6.0;
    }
    let thr: f32 = a.num("--threshold-dbfs", -45.0);
    let interval: u32 = a.num("--interval-ms", 500);
    let silent = a.has("--silent");
    let amp = if silent {
        0.0
    } else {
        common::dbfs_to_lin(level)
    };
    println!(
        "loopback-latency: level={level} dBFS (amp={amp:.4}) threshold={thr} dBFS interval={interval} ms silent={silent}"
    );
    let sh = match a.val("--backend").unwrap_or("wasapi") {
        "wasapi" => {
            let opts = StreamOpts {
                ac3_min_period: a.has("--ac3"),
                ..StreamOpts::default_console()
            };
            let src = if silent {
                RenderSource::Silence
            } else {
                RenderSource::Clicks {
                    amp,
                    interval_ms: interval,
                }
            };
            wasapi_io::duplex(secs, opts, mmcss_task(a), src, thr)
        }
        "cpal" => {
            let buf = a.val("--cpal-buffer").and_then(|v| v.parse().ok());
            cpal_io::duplex(secs, buf, mmcss_task(a), amp, interval, thr)?
        }
        b => return Err(format!("bilinmeyen backend {b}")),
    };
    sh.report("loopback-latency", secs);
    shared::print_latencies(&sh);
    stream_ok(&sh)
}

fn ducking(a: &Args) -> Result<(), String> {
    let secs: u64 = a.num("--secs", 15);
    let pref_optout = a.val("--pref") != Some("default");
    let opts = StreamOpts {
        role: Role::Communications,
        category: category(a, Some(StreamCategory::Communications)),
        raw: false,
        ac3_min_period: false,
        duck_pref: if pref_optout { Some(true) } else { None },
    };
    println!(
        "ducking-test: varsayılan İLETİŞİM cihazında capture+render (sessizlik) {secs} s açık kalacak.\n\
         opts={opts:?}\n\
         Başka bir uygulamada müzik çalarken dinleyin: müzik kısıldı mı? (Ses ayarı değiştirilmez.)"
    );
    let sh = wasapi_io::duplex(secs, opts, Some("Pro Audio"), RenderSource::Silence, 0.0);
    sh.report("ducking-test", secs);
    stream_ok(&sh)?;
    println!("Akışlar kapandı. Gözleminizi (kısıldı / kısılmadı) RESULT.md'ye yazın.");
    Ok(())
}
