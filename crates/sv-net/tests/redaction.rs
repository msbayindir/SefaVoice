//! Log kanaryası: davet akışı boyunca **tüm** `tracing` olayları/span alanları (quinn ve
//! rustls dahil, TRACE düzeyi) ile sv-net tiplerinin `Debug` çıktıları toplanır; anahtar,
//! davet sırrı, davet metni, SAS, exporter türevleri ve IP/port aranır (SECURITY.md).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::fmt::Write as _;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::*;
use sv_core::net::control::{Candidate, CandidateList};
use sv_core::net::transport::Transport;
use sv_net::invite::InviteCode;
use tracing::field::{Field, Visit};
use tracing::span::{Attributes, Id, Record};
use tracing::{Event, Metadata, Subscriber};

#[derive(Clone, Default)]
struct Sink(Arc<Mutex<String>>);

struct V<'a>(&'a mut String);

impl Visit for V<'_> {
    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        let _ = write!(self.0, " {}={:?}", field.name(), value);
    }
}

struct Capture {
    sink: Sink,
    next: AtomicU64,
}

impl Subscriber for Capture {
    fn enabled(&self, _: &Metadata<'_>) -> bool {
        true
    }
    fn new_span(&self, span: &Attributes<'_>) -> Id {
        let mut s = self.sink.0.lock().unwrap();
        let m = span.metadata();
        let _ = write!(s, "\nSPAN {} {} {}", m.level(), m.target(), m.name());
        span.record(&mut V(&mut s));
        Id::from_u64(self.next.fetch_add(1, Ordering::Relaxed) + 1)
    }
    fn record(&self, _: &Id, values: &Record<'_>) {
        let mut s = self.sink.0.lock().unwrap();
        values.record(&mut V(&mut s));
    }
    fn record_follows_from(&self, _: &Id, _: &Id) {}
    fn event(&self, event: &Event<'_>) {
        let mut s = self.sink.0.lock().unwrap();
        let _ = write!(
            s,
            "\nEVENT {} {}",
            event.metadata().level(),
            event.metadata().target()
        );
        event.record(&mut V(&mut s));
    }
    fn enter(&self, _: &Id) {}
    fn exit(&self, _: &Id) {}
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn dec_list(b: &[u8]) -> String {
    b.iter()
        .take(6)
        .map(|x| x.to_string())
        .collect::<Vec<_>>()
        .join(", ")
}

#[test]
fn no_secrets_keys_or_addresses_in_logs_or_debug() {
    let sink = Sink::default();
    tracing::subscriber::set_global_default(Capture {
        sink: sink.clone(),
        next: AtomicU64::new(0),
    })
    .unwrap();
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let mut debug = String::new();
    let mut canaries: Vec<String> = Vec::new();
    let mut addr_canaries: Vec<String> = Vec::new();
    rt.block_on(async {
        let h = endpoint(ident());
        let addr = h.local_addr().unwrap();
        let mut c = CandidateList::new();
        c.push(Candidate::new(addr).unwrap()).unwrap();
        let (inv, code) = h.host_invite(c, Duration::from_secs(300)).unwrap();
        let text = code.encode();
        let decoded = InviteCode::decode(text.expose()).unwrap();
        let j = endpoint(ident());
        let (tj, acc) = tokio::join!(j.dial_invite(addr, &decoded), h.accept());
        let mut tj = tj.unwrap();
        let acc = acc.unwrap();
        let sas = tj.sas().unwrap();
        let leg = tj.leg_id().unwrap();
        // Başarısız deneme de log üretsin.
        let k = endpoint(ident());
        let r = k.dial_invite(addr, &decoded).await;

        for x in [
            format!("{h:?}"),
            format!("{j:?}"),
            format!("{inv:?}"),
            format!("{code:?}"),
            format!("{decoded:?}"),
            format!("{text:?}"),
            format!("{tj:?}"),
            format!("{acc:?}"),
            format!("{sas:?}"),
            format!("{leg:?}"),
            format!("{r:?}"),
            format!("{:?}", tj.mode()),
            format!("{:?}", tj.path_stats()),
            format!("{:?}", tj.counters()),
            format!("{:?}", h.trust()),
            format!("{:?}", h.gate_stats()),
            format!("{:?}", h.accept_stats()),
            format!("{:?}", decoded.secret()),
            format!("{:?}", decoded.session_id()),
            format!("{:?}", decoded.candidates()),
            format!("{:?}", h.public_key()),
            format!("{:?}", ident()),
        ] {
            debug.push_str(&x);
            debug.push('\n');
        }
        for pk in [h.public_key(), j.public_key(), k.public_key()] {
            canaries.push(hex(pk.as_bytes()));
            canaries.push(hex(pk.as_bytes()).to_uppercase());
            canaries.push(dec_list(pk.as_bytes()));
        }
        canaries.push(hex(decoded.secret().expose()));
        canaries.push(dec_list(decoded.secret().expose()));
        canaries.push(hex(decoded.session_id().as_bytes()));
        canaries.push(dec_list(decoded.session_id().as_bytes()));
        canaries.push(text.expose()[3..23].to_string());
        canaries.push(hex(leg.as_bytes()));
        canaries.push(dec_list(leg.as_bytes()));
        canaries.push(format!("{:?}", sas.expose()));
        for a in [addr, j.local_addr().unwrap(), k.local_addr().unwrap()] {
            addr_canaries.push(format!(":{}", a.port()));
        }
        addr_canaries.push("127.0.0.1".into());
        addr_canaries.push("127, 0, 0, 1".into());
        tj.close(sv_core::net::CloseCode::Normal);
        tokio::time::sleep(Duration::from_millis(100)).await;
    });
    drop(rt);
    let logs = sink.0.lock().unwrap().clone();
    let events = logs.matches("\nEVENT ").count();
    let spans = logs.matches("\nSPAN ").count();
    eprintln!(
        "KANARYA: {} olay, {} span, {} B log, {} B Debug; {} kanarya",
        events,
        spans,
        logs.len(),
        debug.len(),
        canaries.len()
    );
    if std::env::var("SV_DUMP_LOG_ADDR").is_ok() {
        for l in logs.lines().filter(|l| l.contains("127.0.0.1")) {
            eprintln!("ADDR {}", l.chars().take(140).collect::<String>());
        }
    }
    let mut leaks = Vec::new();
    for c in &canaries {
        if debug.contains(c.as_str()) {
            leaks.push(format!("Debug ⊃ {c}"));
        }
        if logs.contains(c.as_str()) {
            // Hangi hedef sızdırdı?
            let line = logs
                .lines()
                .find(|l| l.contains(c.as_str()))
                .unwrap_or_default()
                .chars()
                .take(160)
                .collect::<String>();
            leaks.push(format!("log ⊃ {c}: {line}"));
        }
    }
    // Adres: Debug'da hiç; sv_* hedeflerinde hiç; üçüncü taraf hedeflerde yalnızca TRACE
    // düzeyinde kabul edilir (quinn_proto IP:port yazar → uygulama log filtresi üçüncü taraf
    // hedefleri en çok DEBUG'a sınırlamalıdır; rapor "Entegratörden istenenler").
    let mut third_party_trace = 0usize;
    for c in &addr_canaries {
        if debug.contains(c.as_str()) {
            leaks.push(format!("Debug ⊃ {c}"));
        }
        for l in logs.lines().filter(|l| l.contains(c.as_str())) {
            let mut it = l.split_whitespace();
            let (_kind, level, target) = (it.next(), it.next(), it.next().unwrap_or(""));
            if target.starts_with("sv_") || level != Some("TRACE") {
                leaks.push(format!(
                    "log ⊃ {c}: {}",
                    l.chars().take(160).collect::<String>()
                ));
            } else {
                third_party_trace += 1;
            }
        }
    }
    eprintln!("KANARYA: üçüncü taraf TRACE satırında adres: {third_party_trace}");
    assert!(leaks.is_empty(), "sızıntı:\n{}", leaks.join("\n"));
}
