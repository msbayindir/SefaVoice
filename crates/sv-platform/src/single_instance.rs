//! Single instance: named mutex + named pipe with a user-only ACL. Owner: T011.
//!
//! - The first instance owns the mutex `Local\SefaVoice.<user SID>` and serves the pipe
//!   `\\.\pipe\SefaVoice.<user SID>` (`PIPE_REJECT_REMOTE_CLIENTS`,
//!   `FILE_FLAG_FIRST_PIPE_INSTANCE`, DACL granting access **only** to the current user's SID,
//!   message mode, one instance, 64-byte buffers).
//! - A second instance connects, writes exactly [`SHOW_REQUEST`] and exits. The channel carries
//!   nothing else: no invite text, no arguments. The server reads at most [`MAX_REQUEST`] bytes
//!   per message; anything that is not exactly [`SHOW_REQUEST`] (longer, shorter, different,
//!   multi-part) is rejected and the connection is closed.
//! - Threat notes: another local user cannot open the pipe (DACL) and remote clients are
//!   rejected. A process of the *same* user could squat the names first. **Fail closed:** the
//!   server creates the pipe with `FILE_FLAG_FIRST_PIPE_INSTANCE` and a single instance, so if
//!   the name already exists `CreateNamedPipeW` fails, [`pipe_server`] returns
//!   [`PipeServer::FailClosed`] and the server thread returns **without connecting or reading
//!   anything** (the app still runs; logged as a warning without the name). A second
//!   instance's "show" would then reach the squatter, which only ever receives the fixed
//!   request (nothing secret is sent).
//!
//! The parser and the name builders are pure and unit-tested on every OS; the Win32 shell is
//! `cfg(windows)`.

/// The only request: show the main window.
pub const SHOW_REQUEST: &[u8] = b"SEFAVOICE/1 SHOW";
/// Largest message read from the pipe.
pub const MAX_REQUEST: usize = 64;

/// Parsed request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IpcRequest {
    /// Show and focus the main window.
    Show,
}

/// Rejection reason (content is never echoed or logged).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IpcReject {
    /// Empty message.
    Empty,
    /// Longer than [`MAX_REQUEST`] (or the read reported more data).
    TooLong,
    /// Not the show request.
    Unknown,
}

/// Parses one complete pipe message. `more_data`: the read reported `ERROR_MORE_DATA` (the
/// message did not fit the buffer).
pub fn parse_request(msg: &[u8], more_data: bool) -> Result<IpcRequest, IpcReject> {
    if more_data || msg.len() > MAX_REQUEST {
        return Err(IpcReject::TooLong);
    }
    if msg.is_empty() {
        return Err(IpcReject::Empty);
    }
    if msg == SHOW_REQUEST {
        Ok(IpcRequest::Show)
    } else {
        Err(IpcReject::Unknown)
    }
}

/// `dwOpenMode` of the server pipe: `PIPE_ACCESS_INBOUND` (0x1) | `FILE_FLAG_FIRST_PIPE_INSTANCE`
/// (0x0008_0000). Checked against the `windows` constants at compile time.
pub const PIPE_OPEN_MODE: u32 = 0x0000_0001 | 0x0008_0000;
/// `dwPipeMode`: `PIPE_TYPE_MESSAGE` (0x4) | `PIPE_READMODE_MESSAGE` (0x2) | `PIPE_WAIT` (0) |
/// `PIPE_REJECT_REMOTE_CLIENTS` (0x8).
pub const PIPE_MODE: u32 = 0x4 | 0x2 | 0x8;
/// Pipe instances (one: a squatter cannot add a second instance next to ours, and we cannot
/// add one next to a squatter's).
pub const PIPE_MAX_INSTANCES: u32 = 1;

/// What the first instance's server does after trying to create its pipe.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PipeServer {
    /// The pipe is ours: serve "show" requests.
    Serve,
    /// The name already exists (squatted or a stale instance): never connect, never read.
    FailClosed,
}

/// Decision for [`PipeServer`]. `created_first_instance`: `CreateNamedPipeW` with
/// [`PIPE_OPEN_MODE`] succeeded.
pub const fn pipe_server(created_first_instance: bool) -> PipeServer {
    if created_first_instance {
        PipeServer::Serve
    } else {
        PipeServer::FailClosed
    }
}

/// Accepts only a well-formed string SID (`S-1-…`: ASCII digits, `-`, `S`).
fn sid_is_safe(sid: &str) -> bool {
    sid.len() <= 184
        && sid.starts_with("S-1-")
        && sid
            .bytes()
            .all(|b| b.is_ascii_digit() || b == b'-' || b == b'S')
}

/// Pipe name for a user SID (`None` if the SID is not a plain string SID).
pub fn pipe_name(sid: &str) -> Option<String> {
    sid_is_safe(sid).then(|| format!(r"\\.\pipe\SefaVoice.{sid}"))
}

/// Mutex name for a user SID (session-local namespace).
pub fn mutex_name(sid: &str) -> Option<String> {
    sid_is_safe(sid).then(|| format!(r"Local\SefaVoice.{sid}"))
}

/// SDDL of the pipe: protected DACL, one ACE granting generic-all to the user SID only.
pub fn pipe_sddl(sid: &str) -> Option<String> {
    sid_is_safe(sid).then(|| format!("D:P(A;;GA;;;{sid})"))
}

#[cfg(windows)]
pub use self::win::{Instance, SingleInstanceError, acquire};

#[cfg(windows)]
mod win {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::thread::JoinHandle;

    use windows::Win32::Foundation::{
        CloseHandle, ERROR_ALREADY_EXISTS, ERROR_MORE_DATA, ERROR_PIPE_CONNECTED, GENERIC_WRITE,
        GetLastError, HANDLE, HLOCAL, LocalFree,
    };
    use windows::Win32::Security::Authorization::{
        ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
        SDDL_REVISION_1,
    };
    use windows::Win32::Security::{
        GetTokenInformation, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER,
        TokenUser,
    };
    use windows::Win32::Storage::FileSystem::{
        CreateFileW, FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_SHARE_NONE, FlushFileBuffers,
        OPEN_EXISTING, PIPE_ACCESS_INBOUND, ReadFile, WriteFile,
    };
    use windows::Win32::System::Pipes::{
        ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_READMODE_MESSAGE,
        PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_MESSAGE, PIPE_WAIT, WaitNamedPipeW,
    };
    use windows::Win32::System::Threading::{CreateMutexW, GetCurrentProcess, OpenProcessToken};
    use windows::core::{HSTRING, PWSTR};

    use super::{
        IpcRequest, MAX_REQUEST, PIPE_MAX_INSTANCES, PIPE_MODE, PIPE_OPEN_MODE, PipeServer,
        SHOW_REQUEST, mutex_name, parse_request, pipe_name, pipe_sddl, pipe_server,
    };

    // The pure constants (tested on every OS) are exactly the flags passed to Win32.
    const _: () =
        assert!(PIPE_OPEN_MODE == PIPE_ACCESS_INBOUND.0 | FILE_FLAG_FIRST_PIPE_INSTANCE.0);
    const _: () = assert!(
        PIPE_MODE
            == PIPE_TYPE_MESSAGE.0
                | PIPE_READMODE_MESSAGE.0
                | PIPE_WAIT.0
                | PIPE_REJECT_REMOTE_CLIENTS.0
    );

    /// Error (no names, SIDs or paths inside).
    #[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
    pub enum SingleInstanceError {
        /// The current user SID could not be read.
        #[error("single instance: user SID unavailable")]
        Sid,
        /// The mutex could not be created.
        #[error("single instance: mutex failed")]
        Mutex,
    }

    /// Owned handle closed on drop.
    struct OwnedHandle(HANDLE);

    impl Drop for OwnedHandle {
        fn drop(&mut self) {
            if !self.0.is_invalid() {
                // SAFETY: the handle was returned by a successful Create*/Open* call, is owned
                // exclusively by this wrapper and is closed exactly once here.
                let _ = unsafe { CloseHandle(self.0) };
            }
        }
    }

    // SAFETY: a kernel handle value is not tied to the creating thread; the wrapper is the
    // sole owner, so moving it to the server thread is sound.
    unsafe impl Send for OwnedHandle {}

    /// Result of [`acquire`].
    pub enum Instance {
        /// This is the first instance. Keep it alive for the whole process: dropping it
        /// releases the mutex and stops the pipe server.
        Primary(PrimaryGuard),
        /// Another instance runs; it was asked to show its window (`notified`). Exit.
        Secondary {
            /// The show request was delivered.
            notified: bool,
        },
    }

    impl core::fmt::Debug for Instance {
        fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
            match self {
                Self::Primary(_) => f.write_str("Primary"),
                Self::Secondary { notified } => write!(f, "Secondary {{ notified: {notified} }}"),
            }
        }
    }

    /// Mutex + pipe server of the first instance.
    pub struct PrimaryGuard {
        _mutex: OwnedHandle,
        stop: Arc<AtomicBool>,
        pipe: Option<String>,
        server: Option<JoinHandle<()>>,
    }

    impl Drop for PrimaryGuard {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Release);
            // Unblock `ConnectNamedPipe` by connecting once (sends nothing).
            if let Some(name) = self.pipe.as_deref() {
                let _ = connect(name);
            }
            if let Some(t) = self.server.take() {
                let _ = t.join();
            }
        }
    }

    /// Current user's string SID.
    fn user_sid() -> Option<String> {
        let mut token = HANDLE::default();
        // SAFETY: pseudo handle of the current process; `token` receives a new handle that is
        // wrapped and closed below.
        unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) }.ok()?;
        let token = OwnedHandle(token);
        let mut buf = [0u64; 64]; // 512 bytes, 8-aligned: enough for TOKEN_USER + SID
        let mut len = 0u32;
        // SAFETY: `buf` is writable for `size_of_val(&buf)` bytes and outlives the call; `len`
        // receives the used size.
        unsafe {
            GetTokenInformation(
                token.0,
                TokenUser,
                Some(buf.as_mut_ptr().cast()),
                u32::try_from(core::mem::size_of_val(&buf)).ok()?,
                &mut len,
            )
        }
        .ok()?;
        // SAFETY: on success the buffer starts with a TOKEN_USER (8-aligned buffer) whose SID
        // pointer points into the same buffer, which is alive here.
        let user = unsafe { &*buf.as_ptr().cast::<TOKEN_USER>() };
        let mut s = PWSTR::null();
        // SAFETY: valid SID from the token; `s` receives a LocalAlloc'ed string freed below.
        unsafe { ConvertSidToStringSidW(user.User.Sid, &mut s) }.ok()?;
        // SAFETY: `s` is a valid NUL-terminated wide string from the call above.
        let out = unsafe { s.to_string() }.ok();
        // SAFETY: frees the LocalAlloc'ed buffer exactly once.
        let _ = unsafe { LocalFree(Some(HLOCAL(s.0.cast()))) };
        out
    }

    /// Takes the mutex or notifies the running instance.
    pub fn acquire(on_show: Box<dyn Fn() + Send>) -> Result<Instance, SingleInstanceError> {
        let sid = user_sid().ok_or(SingleInstanceError::Sid)?;
        let (Some(mname), Some(pname), Some(sddl)) =
            (mutex_name(&sid), pipe_name(&sid), pipe_sddl(&sid))
        else {
            return Err(SingleInstanceError::Sid);
        };
        // SAFETY: plain call with an owned wide string; the returned handle is wrapped.
        let m = unsafe { CreateMutexW(None, false, &HSTRING::from(mname.as_str())) }
            .map_err(|_| SingleInstanceError::Mutex)?;
        // SAFETY: reads the calling thread's last error right after `CreateMutexW`.
        let existed = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
        let mutex = OwnedHandle(m);
        if existed {
            drop(mutex);
            let notified = connect(&pname).is_some_and(|h| write_show(&h));
            return Ok(Instance::Secondary { notified });
        }
        let stop = Arc::new(AtomicBool::new(false));
        let st = stop.clone();
        let name = pname.clone();
        let server = std::thread::Builder::new()
            .name("sv-single-instance".to_owned())
            .spawn(move || serve(&name, &sddl, &st, on_show.as_ref()))
            .ok();
        if server.is_none() {
            tracing::warn!("single instance: pipe server thread not started");
        }
        Ok(Instance::Primary(PrimaryGuard {
            _mutex: mutex,
            stop,
            pipe: server.is_some().then_some(pname),
            server,
        }))
    }

    fn connect(name: &str) -> Option<OwnedHandle> {
        let wname = HSTRING::from(name);
        // SAFETY: plain calls with an owned wide string; the handle is wrapped.
        unsafe {
            let _ = WaitNamedPipeW(&wname, 2_000);
            CreateFileW(
                &wname,
                GENERIC_WRITE.0,
                FILE_SHARE_NONE,
                None,
                OPEN_EXISTING,
                Default::default(),
                None,
            )
        }
        .ok()
        .map(OwnedHandle)
    }

    fn write_show(h: &OwnedHandle) -> bool {
        let mut written = 0u32;
        // SAFETY: `SHOW_REQUEST` is a static buffer; `written` is a local.
        let ok = unsafe { WriteFile(h.0, Some(SHOW_REQUEST), Some(&mut written), None) }.is_ok();
        // SAFETY: valid pipe handle owned by `h`.
        let _ = unsafe { FlushFileBuffers(h.0) };
        ok && written as usize == SHOW_REQUEST.len()
    }

    fn create_pipe(name: &str, sddl: &str) -> Option<OwnedHandle> {
        let mut sd = PSECURITY_DESCRIPTOR::default();
        // SAFETY: SDDL string built from a validated SID; `sd` receives a LocalAlloc'ed
        // descriptor freed below after `CreateNamedPipeW` copied it.
        unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                &HSTRING::from(sddl),
                SDDL_REVISION_1,
                &mut sd,
                None,
            )
        }
        .ok()?;
        let sa = SECURITY_ATTRIBUTES {
            nLength: u32::try_from(core::mem::size_of::<SECURITY_ATTRIBUTES>()).ok()?,
            lpSecurityDescriptor: sd.0,
            bInheritHandle: false.into(),
        };
        let buf = u32::try_from(MAX_REQUEST).ok()?;
        // SAFETY: `sa` and the descriptor are alive for the call; the returned handle is
        // checked and wrapped.
        let h = unsafe {
            CreateNamedPipeW(
                &HSTRING::from(name),
                PIPE_ACCESS_INBOUND | FILE_FLAG_FIRST_PIPE_INSTANCE,
                PIPE_TYPE_MESSAGE | PIPE_READMODE_MESSAGE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                PIPE_MAX_INSTANCES,
                buf,
                buf,
                0,
                Some(&sa),
            )
        };
        // SAFETY: frees the descriptor allocated above exactly once.
        let _ = unsafe { LocalFree(Some(HLOCAL(sd.0))) };
        (!h.is_invalid()).then_some(OwnedHandle(h))
    }

    fn serve(name: &str, sddl: &str, stop: &AtomicBool, on_show: &(dyn Fn() + Send)) {
        let created = create_pipe(name, sddl);
        let (PipeServer::Serve, Some(pipe)) = (pipe_server(created.is_some()), created) else {
            // Fail closed: the name exists (possibly squatted). Nothing is connected or read.
            tracing::warn!("single instance: pipe not created (name in use?)");
            return;
        };
        let mut buf = [0u8; MAX_REQUEST];
        while !stop.load(Ordering::Acquire) {
            // SAFETY: valid pipe handle; blocking connect without OVERLAPPED.
            let connected = unsafe { ConnectNamedPipe(pipe.0, None) }.is_ok()
                // SAFETY: reads this thread's last error right after the call.
                || unsafe { GetLastError() } == ERROR_PIPE_CONNECTED;
            if stop.load(Ordering::Acquire) {
                break;
            }
            if connected {
                let mut read = 0u32;
                // SAFETY: `buf` is a local fixed buffer; at most its length is written.
                let r = unsafe { ReadFile(pipe.0, Some(&mut buf), Some(&mut read), None) };
                // SAFETY: last error of this thread right after `ReadFile`.
                let more = r.is_err() && unsafe { GetLastError() } == ERROR_MORE_DATA;
                let n = (read as usize).min(buf.len());
                let msg = buf.get(..n).unwrap_or(&[]);
                match parse_request(msg, more) {
                    Ok(IpcRequest::Show) if r.is_ok() => on_show(),
                    Ok(IpcRequest::Show) => {}
                    Err(_) => tracing::warn!("single instance: request rejected"),
                }
                buf.fill(0);
            }
            // SAFETY: valid pipe handle; ends this client's connection.
            let _ = unsafe { DisconnectNamedPipe(pipe.0) };
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn only_the_exact_show_request_is_accepted() {
        assert_eq!(parse_request(SHOW_REQUEST, false), Ok(IpcRequest::Show));
        assert_eq!(parse_request(SHOW_REQUEST, true), Err(IpcReject::TooLong));
        assert_eq!(parse_request(b"", false), Err(IpcReject::Empty));
        let mut longer = SHOW_REQUEST.to_vec();
        longer.push(b'\n');
        for bad in [
            &longer[..],
            &SHOW_REQUEST[..SHOW_REQUEST.len() - 1],
            b"sefavoice/1 show",
            b"SEFAVOICE/1 JOIN SV1-AAAA-BBBB",
            b"SV1-INVITE-TEXT",
            b"SEFAVOICE/2 SHOW",
            b"\0",
        ] {
            assert_eq!(
                parse_request(bad, false),
                Err(IpcReject::Unknown),
                "{bad:?}"
            );
        }
        assert_eq!(
            parse_request(&[b'A'; MAX_REQUEST + 1], false),
            Err(IpcReject::TooLong)
        );
        assert_eq!(
            parse_request(&[b'A'; MAX_REQUEST], false),
            Err(IpcReject::Unknown)
        );
    }

    #[test]
    fn fuzz_like_random_messages_never_accepted() {
        // Deterministic xorshift; every non-exact message must be rejected.
        let mut x: u64 = 0x9E37_79B9_7F4A_7C15;
        for _ in 0..20_000 {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            let len = (x % 80) as usize;
            let msg: Vec<u8> = (0..len)
                .map(|i| (x.rotate_left(i as u32 % 64) & 0xFF) as u8)
                .collect();
            let r = parse_request(&msg, false);
            if msg == SHOW_REQUEST {
                assert_eq!(r, Ok(IpcRequest::Show));
            } else {
                assert!(r.is_err());
            }
        }
    }

    /// Squatted name: the server fails closed (no connect, no read); the flags that make
    /// `CreateNamedPipeW` fail on an existing name are present.
    #[test]
    fn squatted_pipe_fails_closed() {
        assert_eq!(pipe_server(false), PipeServer::FailClosed);
        assert_eq!(pipe_server(true), PipeServer::Serve);
        // FILE_FLAG_FIRST_PIPE_INSTANCE, inbound only (never writes back).
        assert_ne!(PIPE_OPEN_MODE & 0x0008_0000, 0);
        assert_eq!(PIPE_OPEN_MODE & 0x3, 0x1);
        // Message mode + remote clients rejected; one instance.
        assert_eq!(PIPE_MODE, 0x4 | 0x2 | 0x8);
        assert_eq!(PIPE_MAX_INSTANCES, 1);
    }

    #[test]
    fn names_require_a_plain_sid() {
        let sid = "S-1-5-21-1004336348-1177238915-682003330-512";
        assert_eq!(
            pipe_name(sid).unwrap(),
            format!(r"\\.\pipe\SefaVoice.{sid}")
        );
        assert_eq!(mutex_name(sid).unwrap(), format!(r"Local\SefaVoice.{sid}"));
        assert_eq!(pipe_sddl(sid).unwrap(), format!("D:P(A;;GA;;;{sid})"));
        for bad in ["", "WD", "S-1-1-0)(A;;GA;;;WD", "S-1-5-21\\x", "s-1-5"] {
            assert!(pipe_name(bad).is_none(), "{bad}");
            assert!(pipe_sddl(bad).is_none(), "{bad}");
        }
    }
}
