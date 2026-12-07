//! Ön-yetki DoS sınırları (TEST_PLAN §7). Yalnızca loopback (127.0.0.0/8).
//!
//! - El sıkışma seli: sunucu **ayrı süreçte**; tepe bellek ve CPU süresi yalnızca sunucuda
//!   ölçülür, sayılar test geçse de CI loguna (yakalanmayan stderr) yazılır (O5).
//! - Sürekli "sahte kaynaklı" Initial seli: Retry'a hiç yanıt vermeyen kaynaklar sunucu için
//!   sahte kaynaktan ayırt edilemez; sel sürerken meşru eş sınırlı sürede bağlanır (O2).
//! - Bekleyen yuva işgali: önek başına 1 yuva; sürekli işgal altında meşru bağlantı süresi
//!   ölçülür ve sınırlanır (O3).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::alloc::{GlobalAlloc, Layout, System};
use std::io::Write as _;
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use common::*;
use sv_core::net::limits::MAX_PENDING_HANDSHAKES;
use sv_core::redact::PublicKey;
use sv_net::limits::{
    HANDSHAKE_DEADLINE, INCOMING_BURST, INCOMING_RATE_PER_SEC, MAX_PENDING_PER_PREFIX,
};
use sv_net::tls;
use sv_net::transport::SvEndpoint;

/// Sayan ayırıcı: anlık ve tepe bayt.
struct Counting;

static CURRENT: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

// SAFETY: Tüm işler `System`'e devredilir; yalnızca atomik sayaç güncellenir.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: Çağıranın `GlobalAlloc::alloc` sözleşmesi aynen aktarılır.
        let p = unsafe { System.alloc(layout) };
        if !p.is_null() {
            let now = CURRENT.fetch_add(layout.size(), Ordering::Relaxed) + layout.size();
            PEAK.fetch_max(now, Ordering::Relaxed);
        }
        p
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: `ptr` bu ayırıcıdan aynı `layout` ile alınmıştır.
        unsafe { System.dealloc(ptr, layout) };
        CURRENT.fetch_sub(layout.size(), Ordering::Relaxed);
    }
}

#[global_allocator]
static GLOBAL: Counting = Counting;

/// Bu sürecin toplam CPU süresi (kullanıcı + çekirdek).
/// Linux: `/proc/self/stat` alan 14 (utime) + 15 (stime), USER_HZ = 100 (Linux ABI'sinde sabit).
#[cfg(target_os = "linux")]
fn process_cpu_time() -> Option<Duration> {
    let s = std::fs::read_to_string("/proc/self/stat").ok()?;
    // `comm` alanı boşluk/parantez içerebilir: son ')' sonrasından alan 3 başlar.
    let rest = s.get(s.rfind(')')? + 2..)?;
    let f: Vec<&str> = rest.split_whitespace().collect();
    let utime: u64 = f.get(14 - 3)?.parse().ok()?;
    let stime: u64 = f.get(15 - 3)?.parse().ok()?;
    Some(Duration::from_millis((utime + stime) * 10))
}

/// Windows: `GetProcessTimes` (100 ns birimli FILETIME).
#[cfg(windows)]
fn process_cpu_time() -> Option<Duration> {
    use windows::Win32::Foundation::FILETIME;
    use windows::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};
    let mut creation = FILETIME::default();
    let mut exit = FILETIME::default();
    let mut kernel = FILETIME::default();
    let mut user = FILETIME::default();
    // SAFETY: Win32 FFI. `GetCurrentProcess` kapatılması gerekmeyen sözde tutamaç döndürür;
    // dört çıktı işaretçisi bu yığın çerçevesinde yaşayan geçerli `FILETIME`'lara işaret eder.
    unsafe {
        GetProcessTimes(
            GetCurrentProcess(),
            &mut creation,
            &mut exit,
            &mut kernel,
            &mut user,
        )
    }
    .ok()?;
    let ft = |f: FILETIME| (u64::from(f.dwHighDateTime) << 32) | u64::from(f.dwLowDateTime);
    Some(Duration::from_nanos((ft(kernel) + ft(user)) * 100))
}

#[cfg(not(any(target_os = "linux", windows)))]
fn process_cpu_time() -> Option<Duration> {
    None
}

const FLOOD: usize = 200;
const FLOOD_IPS: u8 = 20;
/// Sel boyunca sunucu sürecinin tepe bellek artışı üst sınırı. Ölçülen değer (Linux, bu
/// görevin raporu) ~0,33 MiB; sınır ölçümün ~6 katı (Windows ayırıcısı ve yük payı).
const FLOOD_PEAK_LIMIT: u64 = 2 * 1024 * 1024;
/// Sel boyunca sunucu sürecinin CPU süresi üst sınırı (meşru bağlantı dahil; tokio 2 işçi,
/// debug derleme). Ölçülen ~0,17 s (Linux); sınır ~6 katı.
const FLOOD_CPU_LIMIT: Duration = Duration::from_millis(1000);

/// Sunucu alt süreci (yalnızca ebeveyn test tarafından `SV_FLOOD_CHILD=1` ile çalıştırılır):
/// tepe bellek ve CPU **yalnızca sunucu sürecinde** ölçülür (saldırgan istemciler ebeveynde).
/// Protokol (stdout/stdin): `READY <addr> <pk-hex>` → ebeveyn sel + meşru bağlantı →
/// stdin'e `EXIT` → `REPORT` satırı.
#[test]
#[ignore = "yalnızca handshake_flood testi alt süreç olarak çalıştırır"]
fn flood_server_child() {
    use std::io::BufRead;
    if std::env::var("SV_FLOOD_CHILD").ok().as_deref() != Some("1") {
        return;
    }
    let pk = from_hex(&std::env::var("SV_FLOOD_PEER").unwrap());
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async move {
        let b = endpoint(ident());
        b.set_pinned_peer(Some(PublicKey::from_bytes(pk)));
        b.set_listening(true);
        let max_open = Arc::new(AtomicU64::new(0));
        let b = Arc::new(b);
        let sampler = tokio::spawn({
            let (b, max_open) = (b.clone(), max_open.clone());
            async move {
                loop {
                    max_open.fetch_max(b.open_connections() as u64, Ordering::Relaxed);
                    tokio::time::sleep(Duration::from_millis(2)).await;
                }
            }
        });
        let acceptor = tokio::spawn({
            let b = b.clone();
            async move {
                let mut held = Vec::new();
                while let Ok(a) = b.accept().await {
                    held.push(a);
                }
            }
        });
        tokio::time::sleep(Duration::from_millis(50)).await;
        let base = CURRENT.load(Ordering::Relaxed);
        PEAK.store(base, Ordering::Relaxed);
        let cpu0 = process_cpu_time();
        println!(
            "READY {} {}",
            b.local_addr().unwrap(),
            to_hex(b.public_key().as_bytes())
        );
        std::io::stdout().flush().unwrap();
        tokio::task::spawn_blocking(|| {
            let mut line = String::new();
            std::io::stdin().lock().read_line(&mut line).unwrap();
        })
        .await
        .unwrap();
        let cpu_ms = match (cpu0, process_cpu_time()) {
            (Some(a), Some(b)) => b.saturating_sub(a).as_millis().to_string(),
            _ => "na".to_string(),
        };
        sampler.abort();
        acceptor.abort();
        let s = b.gate_stats();
        println!(
            "REPORT peak_delta={} cpu_ms={cpu_ms} max_open={} max_pending={} ignored={} \
             retried={} refused={} accepted={} handshake_failed={} delivered={}",
            PEAK.load(Ordering::Relaxed).saturating_sub(base),
            max_open.load(Ordering::Relaxed),
            s.max_pending,
            s.ignored,
            s.retried,
            s.refused,
            s.accepted,
            b.accept_stats().handshake_failed.load(Ordering::Relaxed),
            b.accept_stats().delivered.load(Ordering::Relaxed),
        );
        std::io::stdout().flush().unwrap();
    });
}

fn to_hex(b: &[u8; 32]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn from_hex(s: &str) -> [u8; 32] {
    let mut pk = [0u8; 32];
    for (i, b) in pk.iter_mut().enumerate() {
        *b = u8::from_str_radix(&s[2 * i..2 * i + 2], 16).unwrap();
    }
    pk
}

fn report_field(report: &str, key: &str) -> u64 {
    report
        .split_whitespace()
        .find_map(|kv| kv.strip_prefix(key).and_then(|v| v.strip_prefix('=')))
        .unwrap()
        .parse()
        .unwrap()
}

/// 200 yabancı anahtarlı bağlantı girişimi (20 kaynak IP'den), davet yok; sunucu ayrı
/// süreçte. Ölçülen: sunucu tepe bellek artışı ve CPU süresi, eşzamanlı bekleyen el sıkışma,
/// açık bağlantı; sel bitince meşru sabitlenmiş eşin bağlanma süresi.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn handshake_flood_is_bounded_and_legit_peer_connects_after() {
    use std::io::{BufRead, BufReader};
    use std::process::{Command, Stdio};

    let a = ident();
    let a_hex = to_hex(a.public_key().as_bytes());
    let a_ep = endpoint_at(lo_ip(250), a);
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args([
            "--ignored",
            "--exact",
            "flood_server_child",
            "--nocapture",
            "--test-threads=1",
        ])
        .env("SV_FLOOD_CHILD", "1")
        .env("SV_FLOOD_PEER", &a_hex)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut out = BufReader::new(child.stdout.take().unwrap());
    let mut stdin = child.stdin.take().unwrap();
    let mut line = String::new();
    let (b_addr, b_pk) = loop {
        line.clear();
        assert!(
            out.read_line(&mut line).unwrap() > 0,
            "alt süreç READY yazmadı"
        );
        // libtest "test flood_server_child ... " önekini aynı satıra yazar.
        if let Some(rest) = line.find("READY ").map(|i| &line[i + 6..]) {
            let mut it = rest.split_whitespace();
            let addr: SocketAddr = it.next().unwrap().parse().unwrap();
            let pk = from_hex(it.next().unwrap());
            break (addr, PublicKey::from_bytes(pk));
        }
    };

    let started = Instant::now();
    let mut tasks = Vec::new();
    for i in 0..FLOOD {
        let ip = 2 + (i % usize::from(FLOOD_IPS)) as u8;
        tasks.push(tokio::spawn(async move {
            let ep = raw_client(lo_ip(ip));
            let stranger = ident();
            let crypto = tls::client_crypto(&stranger, b_pk).unwrap();
            let Ok(connecting) = ep.connect_with(client_cfg(crypto), b_addr, tls::SERVER_NAME)
            else {
                return false;
            };
            let ok = matches!(
                tokio::time::timeout(Duration::from_secs(2), connecting).await,
                Ok(Ok(c)) if raw_pinned_handshake(&c).await.is_some()
            );
            ep.close(0u32.into(), b"");
            ok
        }));
    }
    let mut delivered_to_stranger = 0;
    for t in tasks {
        if t.await.unwrap() {
            delivered_to_stranger += 1;
        }
    }
    let flood_time = started.elapsed();

    // Meşru eş: jeton kovası dolarken birkaç denemede bağlanır.
    let t0 = Instant::now();
    let mut attempts = 0;
    let legit = loop {
        attempts += 1;
        match a_ep.dial_pinned(b_addr, b_pk).await {
            Ok(t) => break t,
            Err(e) => {
                assert!(
                    t0.elapsed() < Duration::from_secs(10),
                    "meşru eş bağlanamadı: {e:?}"
                );
                tokio::time::sleep(Duration::from_millis(500)).await;
            }
        }
    };
    let legit_time = t0.elapsed();
    tokio::time::sleep(Duration::from_millis(100)).await;
    drop(legit);

    writeln!(stdin, "EXIT").unwrap();
    let report = loop {
        line.clear();
        assert!(
            out.read_line(&mut line).unwrap() > 0,
            "alt süreç REPORT yazmadı"
        );
        if let Some(i) = line.find("REPORT ") {
            break line[i..].trim().to_string();
        }
    };
    let _ = child.wait();
    log_uncaptured(&format!(
        "FLOOD n={FLOOD} ips={FLOOD_IPS} sel_süresi={flood_time:?} meşru_bağlantı={legit_time:?} \
         deneme={attempts} sunucu: {report} (sınırlar: peak<{FLOOD_PEAK_LIMIT} B, \
         cpu<{} ms)",
        FLOOD_CPU_LIMIT.as_millis()
    ));
    assert_eq!(delivered_to_stranger, 0);
    assert!(report_field(&report, "max_pending") <= u64::from(MAX_PENDING_HANDSHAKES));
    assert!(report_field(&report, "ignored") > 0);
    assert!(report_field(&report, "retried") > 0);
    // Yalnızca meşru eş teslim edildi.
    assert_eq!(report_field(&report, "delivered"), 1);
    // Açık bağlantı sayısı (kapanıp boşalmayı bekleyenler dahil) kabul edilenle sınırlı.
    let accepted = report_field(&report, "accepted");
    assert!(report_field(&report, "max_open") <= accepted, "{report}");
    // Kova yalnızca adresi doğrulanmış Incoming'e uygulanır: Accept + Refuse kararları kova
    // kapasitesi + hız × süre ile sınırlı (Retry kovadan bağımsız, O2).
    let secs = started.elapsed().as_secs() + 2;
    let decided = accepted + report_field(&report, "refused");
    assert!(
        decided <= u64::from(INCOMING_BURST) + u64::from(INCOMING_RATE_PER_SEC) * secs,
        "{report}"
    );
    assert!(
        report_field(&report, "peak_delta") < FLOOD_PEAK_LIMIT,
        "{report}"
    );
    if !report.contains("cpu_ms=na") {
        assert!(
            u128::from(report_field(&report, "cpu_ms")) < FLOOD_CPU_LIMIT.as_millis(),
            "{report}"
        );
    }
}

/// Gerçek bir quinn istemcisinin ilk Initial datagramını yakalar (sel için şablon).
async fn capture_initial(target_pk: PublicKey) -> Vec<u8> {
    let cap = tokio::net::UdpSocket::bind(lo()).await.unwrap();
    let cap_addr = cap.local_addr().unwrap();
    let ep = raw_client(lo());
    let crypto = tls::client_crypto(&ident(), target_pk).unwrap();
    let _connecting = ep
        .connect_with(client_cfg(crypto), cap_addr, tls::SERVER_NAME)
        .unwrap();
    let mut buf = [0u8; 2048];
    let (n, _) = tokio::time::timeout(Duration::from_secs(5), cap.recv_from(&mut buf))
        .await
        .unwrap()
        .unwrap();
    ep.close(0u32.into(), b"");
    buf[..n].to_vec()
}

/// O2: sürekli Initial seli (64 kaynak adresten, Retry'a hiç yanıt verilmez → sunucu için
/// sahte kaynaktan ayırt edilemez) **sürerken** meşru eş 5 kez bağlanır; her bağlantı süresi
/// ölçülür ve sınırlanır. Sel kovayı tüketmez (`ignored == 0`).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn continuous_spoofed_initial_flood_does_not_block_legit_peer() {
    let a = ident();
    let a_pk = a.public_key();
    let a_ep = endpoint_at(lo_ip(9), a);
    let b = endpoint(ident());
    b.set_pinned_peer(Some(a_pk));
    b.set_listening(true);
    let b_addr = b.local_addr().unwrap();
    let b_pk = b.public_key();
    let initial = capture_initial(b_pk).await;

    let stop = Arc::new(AtomicBool::new(false));
    let sent = Arc::new(AtomicU64::new(0));
    let flooder = tokio::spawn({
        let (stop, sent) = (stop.clone(), sent.clone());
        async move {
            let mut socks = Vec::new();
            for i in 0..64u8 {
                // 127.1.0.x: meşru eşten (127.0.0.9) farklı kaynaklar.
                let addr = SocketAddr::from(([127, 1, 0, 10 + i], 0));
                socks.push(tokio::net::UdpSocket::bind(addr).await.unwrap());
            }
            let mut i = 0usize;
            while !stop.load(Ordering::Relaxed) {
                // ~4000 datagram/s: 1 ms'de 4 datagram.
                for _ in 0..4 {
                    let s = &socks[i % socks.len()];
                    if s.send_to(&initial, b_addr).await.is_ok() {
                        sent.fetch_add(1, Ordering::Relaxed);
                    }
                    i += 1;
                }
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        }
    });
    // Sel otursun.
    tokio::time::sleep(Duration::from_millis(500)).await;
    let mut times = Vec::new();
    for round in 0..5 {
        let t0 = Instant::now();
        let t = a_ep.dial_pinned(b_addr, b_pk).await;
        let dt = t0.elapsed();
        assert!(
            t.is_ok(),
            "tur {round}: meşru eş sel altında bağlanamadı: {t:?}"
        );
        let _acc = tokio::time::timeout(Duration::from_secs(5), b.accept())
            .await
            .unwrap()
            .unwrap();
        times.push(dt);
        drop(t);
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    stop.store(true, Ordering::Relaxed);
    flooder.await.unwrap();
    let s = b.gate_stats();
    let max = times.iter().max().copied().unwrap();
    log_uncaptured(&format!(
        "SPOOF_FLOOD gönderilen={} meşru_bağlantı_süreleri={times:?} en_kötü={max:?} kapı={s:?}",
        sent.load(Ordering::Relaxed)
    ));
    assert!(s.retried >= 200, "{s:?}");
    assert_eq!(s.ignored, 0, "sel kovayı tüketmemeli: {s:?}");
    assert_eq!(s.accepted, 5, "{s:?}");
    assert!(max < Duration::from_secs(2), "{times:?}");
}

/// İlk paketi (Retry) geri ileten, sonra eşe hiçbir şey iletmeyen röle: sunucuda bekleyen
/// el sıkışma yuvasını `HANDSHAKE_DEADLINE`'a kadar işgal eder (adres doğrulanmış kaynak).
/// Yukarı yönde yalnızca ilk iki paket (Initial + jetonlu Initial) iletilir: her işgal
/// girişimi kovadan tam 1 jeton harcar (istemcinin yeniden iletimleri kovayı tüketmez; bu
/// test yuva işgalini ölçer, kova açlığı değil — bkz. rapor "kalan riskler").
async fn stall_relay(back_ip: u8, target: SocketAddr) -> (SocketAddr, tokio::task::JoinHandle<()>) {
    let front = Arc::new(tokio::net::UdpSocket::bind(lo()).await.unwrap());
    let back = Arc::new(tokio::net::UdpSocket::bind(lo_ip(back_ip)).await.unwrap());
    let front_addr = front.local_addr().unwrap();
    let task = tokio::spawn(async move {
        let mut client: Option<SocketAddr> = None;
        let mut down_sent = 0u32;
        let mut up_sent = 0u32;
        let mut a = [0u8; 2048];
        let mut b = [0u8; 2048];
        loop {
            tokio::select! {
                r = front.recv_from(&mut a) => {
                    let Ok((n, from)) = r else { break };
                    client = Some(from);
                    if up_sent < 2 {
                        let _ = back.send_to(&a[..n], target).await;
                    }
                    up_sent += 1;
                }
                r = back.recv_from(&mut b) => {
                    let Ok((n, _)) = r else { break };
                    if down_sent == 0
                        && let Some(c) = client
                    {
                        let _ = front.send_to(&b[..n], c).await;
                    }
                    down_sent += 1;
                }
            }
        }
    });
    (front_addr, task)
}

/// İşgalci: düşünce röle ve istemci görevleri durdurulur.
struct Occupier {
    ep: quinn::Endpoint,
    tasks: Vec<tokio::task::JoinHandle<()>>,
}

impl Drop for Occupier {
    fn drop(&mut self) {
        for t in &self.tasks {
            t.abort();
        }
        self.ep.close(0u32.into(), b"");
    }
}

async fn occupy(target: SocketAddr, b_pk: PublicKey, back_ip: u8) -> Occupier {
    let (front, relay) = stall_relay(back_ip, target).await;
    let ep = raw_client(lo());
    let crypto = tls::client_crypto(&ident(), b_pk).unwrap();
    let connecting = ep
        .connect_with(client_cfg(crypto), front, tls::SERVER_NAME)
        .unwrap();
    let h = tokio::spawn(async move {
        let _ = tokio::time::timeout(Duration::from_secs(10), connecting).await;
    });
    Occupier {
        ep,
        tasks: vec![relay, h],
    }
}

/// Sürekli işgal: her saldırgan kaynağı (IPv4 adresi = önek) saniyede bir yeni işgal
/// girişimi başlatır ve son 4'ünü canlı tutar; böylece kendi yuvası boşalır boşalmaz ≤ 1 s
/// içinde yeniden alınır. Kova payı: kaynak başına 1 jeton/s.
fn continuous_occupation(
    target: SocketAddr,
    b_pk: PublicKey,
    ips: &[u8],
) -> Vec<tokio::task::JoinHandle<()>> {
    ips.iter()
        .map(|&ip| {
            tokio::spawn(async move {
                let mut live: std::collections::VecDeque<Occupier> =
                    std::collections::VecDeque::new();
                loop {
                    live.push_back(occupy(target, b_pk, ip).await);
                    if live.len() > 4 {
                        live.pop_front();
                    }
                    tokio::time::sleep(Duration::from_secs(1)).await;
                }
            })
        })
        .collect()
}

struct AbortAll(Vec<tokio::task::JoinHandle<()>>);

impl Drop for AbortAll {
    fn drop(&mut self) {
        for t in &self.0 {
            t.abort();
        }
    }
}

async fn legit_dial_until(
    a_ep: &SvEndpoint,
    b: &SvEndpoint,
    b_addr: SocketAddr,
    b_pk: PublicKey,
    retry_every: Duration,
    give_up: Duration,
) -> (Duration, u32) {
    let t0 = Instant::now();
    let mut attempts = 0;
    loop {
        attempts += 1;
        match a_ep.dial_pinned(b_addr, b_pk).await {
            Ok(t) => {
                let dt = t0.elapsed();
                let _acc = tokio::time::timeout(Duration::from_secs(5), b.accept())
                    .await
                    .unwrap()
                    .unwrap();
                drop(t);
                return (dt, attempts);
            }
            Err(e) => {
                assert!(
                    t0.elapsed() < give_up,
                    "meşru eş bağlanamadı: {e:?} deneme={attempts} kapı={:?}",
                    b.gate_stats()
                );
                tokio::time::sleep(retry_every).await;
            }
        }
    }
}

/// O3: önek başına 1 bekleyen yuva.
/// 1. Tek kaynaktan 3 eşzamanlı işgal girişimi yalnızca 1 yuva alır.
/// 2. 3 kaynaktan **sürekli** işgal: saldırgan en çok 3 yuva tutar; meşru eş her seferinde ilk
///    denemede bağlanır (5 ölçüm).
/// 3. 5 kaynaktan sürekli işgal (4 yuvanın hepsi): yalnızca ölçüm (12 s bütçede bağlanıp
///    bağlanamadığı ve süre CI loguna yazılır); sınır yok — bkz. rapor.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn pending_slot_occupation_and_legit_reconnect() {
    let a = ident();
    let a_pk = a.public_key();
    let a_ep = endpoint_at(lo_ip(9), a);
    let b = endpoint(ident());
    b.set_pinned_peer(Some(a_pk));
    b.set_listening(true);
    let b_addr = b.local_addr().unwrap();
    let b_pk = b.public_key();

    // 1: tek kaynak (127.0.0.2) 3 yuva ister → 1.
    let mut hold = Vec::new();
    for _ in 0..3 {
        hold.push(occupy(b_addr, b_pk, 2).await);
    }
    assert!(
        wait_until(Duration::from_secs(2), || b.gate_stats().refused >= 2).await,
        "{:?}",
        b.gate_stats()
    );
    assert_eq!(b.gate_stats().pending, MAX_PENDING_PER_PREFIX);
    drop(hold);
    assert!(
        wait_until(HANDSHAKE_DEADLINE + Duration::from_secs(1), || b
            .gate_stats()
            .pending
            == 0)
        .await
    );
    tokio::time::sleep(Duration::from_millis(1000)).await;

    // 2: 3 kaynaktan sürekli işgal.
    let occ = AbortAll(continuous_occupation(b_addr, b_pk, &[2, 3, 4]));
    assert!(
        wait_until(Duration::from_secs(3), || b.gate_stats().pending == 3).await,
        "{:?}",
        b.gate_stats()
    );
    let mut times = Vec::new();
    for _ in 0..5 {
        let (dt, attempts) = legit_dial_until(
            &a_ep,
            &b,
            b_addr,
            b_pk,
            Duration::from_millis(250),
            Duration::from_secs(10),
        )
        .await;
        assert_eq!(attempts, 1, "3 kaynaklı işgal meşru eşi engellememeli");
        times.push(dt);
        tokio::time::sleep(Duration::from_millis(700)).await;
    }
    let max_pending_3 = b.gate_stats().max_pending;
    drop(occ);
    log_uncaptured(&format!(
        "OCCUPY3 meşru_bağlantı_süreleri={times:?} kapı={:?}",
        b.gate_stats()
    ));
    assert!(
        times.iter().all(|t| *t < Duration::from_secs(2)),
        "{times:?}"
    );
    assert!(max_pending_3 <= MAX_PENDING_HANDSHAKES);
    assert!(
        wait_until(HANDSHAKE_DEADLINE + Duration::from_secs(5), || b
            .gate_stats()
            .pending
            == 0)
        .await
    );
    tokio::time::sleep(Duration::from_millis(1000)).await;

    // 3: 5 kaynaktan sürekli işgal: 4 yuvanın hepsi dolu. **Yalnızca ölçüm**: ≥ 4 önek
    // kontrol eden saldırgan küresel 4 yuvayı sürekli tutabilir; meşru eşin bağlanması yuva
    // yarışını kazanmasına bağlıdır ve sınırlanamaz (rapor: kalan risk + öneri).
    let refused0 = b.gate_stats().refused;
    let occ = AbortAll(continuous_occupation(b_addr, b_pk, &[2, 3, 4, 5, 6]));
    assert!(
        wait_until(Duration::from_secs(3), || b.gate_stats().pending
            == MAX_PENDING_HANDSHAKES)
        .await
    );
    // Yuva boşluklarını gözle: 5 ms aralıkla bekleyen sayısı < 4 olan örnek oranı.
    let b = Arc::new(b);
    let gaps = Arc::new(AtomicU64::new(0));
    let samples = Arc::new(AtomicU64::new(0));
    let sampler = AbortAll(vec![tokio::spawn({
        let (b, gaps, samples) = (b.clone(), gaps.clone(), samples.clone());
        async move {
            loop {
                samples.fetch_add(1, Ordering::Relaxed);
                if b.gate_stats().pending < MAX_PENDING_HANDSHAKES {
                    gaps.fetch_add(1, Ordering::Relaxed);
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        }
    })]);
    let t0 = Instant::now();
    let mut attempts = 0u32;
    let mut outcome = None;
    while t0.elapsed() < Duration::from_secs(12) {
        attempts += 1;
        if let Ok(t) = a_ep.dial_pinned(b_addr, b_pk).await {
            outcome = Some(t0.elapsed());
            drop(t);
            break;
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    drop(occ);
    log_uncaptured(&format!(
        "OCCUPY5 (ölçüm) bağlandı={outcome:?} deneme={attempts} bütçe=12s \
         boş_yuva_örnek_oranı={}/{} kapı={:?}",
        gaps.load(Ordering::Relaxed),
        samples.load(Ordering::Relaxed),
        b.gate_stats()
    ));
    drop(sampler);
    assert!(b.gate_stats().refused > refused0);
    assert!(b.gate_stats().max_pending <= MAX_PENDING_HANDSHAKES);
}
