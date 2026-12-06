//! Istemci tarafinda TLS 1.3 bilet sayaci: sunucunun bilet verip vermedigini
//! calisma zamaninda olcer (urun ayari: 0 bilet beklenir).

use std::fmt;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

use rustls::client::{ClientSessionStore, Tls12ClientSessionValue, Tls13ClientSessionValue};
use rustls::pki_types::ServerName;
use rustls::NamedGroup;

pub struct CountingStore {
    inserted: AtomicUsize,
    taken: AtomicUsize,
    tickets: Mutex<Vec<Tls13ClientSessionValue>>,
}

impl fmt::Debug for CountingStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "CountingStore{{inserted:{}, taken:{}}}",
            self.inserted(),
            self.taken()
        )
    }
}

impl CountingStore {
    pub fn new() -> Self {
        Self {
            inserted: AtomicUsize::new(0),
            taken: AtomicUsize::new(0),
            tickets: Mutex::new(Vec::new()),
        }
    }

    pub fn inserted(&self) -> usize {
        self.inserted.load(Ordering::SeqCst)
    }

    pub fn taken(&self) -> usize {
        self.taken.load(Ordering::SeqCst)
    }
}

impl ClientSessionStore for CountingStore {
    fn set_kx_hint(&self, _server_name: ServerName<'static>, _group: NamedGroup) {}

    fn kx_hint(&self, _server_name: &ServerName<'_>) -> Option<NamedGroup> {
        None
    }

    fn set_tls12_session(
        &self,
        _server_name: ServerName<'static>,
        _value: Tls12ClientSessionValue,
    ) {
    }

    fn tls12_session(&self, _server_name: &ServerName<'_>) -> Option<Tls12ClientSessionValue> {
        None
    }

    fn remove_tls12_session(&self, _server_name: &ServerName<'static>) {}

    fn insert_tls13_ticket(
        &self,
        _server_name: ServerName<'static>,
        value: Tls13ClientSessionValue,
    ) {
        self.inserted.fetch_add(1, Ordering::SeqCst);
        let mut g = self.tickets.lock().unwrap_or_else(|p| p.into_inner());
        if g.len() < 8 {
            g.push(value);
        }
    }

    fn take_tls13_ticket(
        &self,
        _server_name: &ServerName<'static>,
    ) -> Option<Tls13ClientSessionValue> {
        let mut g = self.tickets.lock().unwrap_or_else(|p| p.into_inner());
        let v = g.pop();
        if v.is_some() {
            self.taken.fetch_add(1, Ordering::SeqCst);
        }
        v
    }
}
