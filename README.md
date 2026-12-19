<p align="center">
  <img src="docs/assets/logo.svg" width="112" alt="SefaVoice logo">
</p>

<h1 align="center">SefaVoice</h1>

<p align="center"><b>Private, low-latency voice chat for two. No servers. No accounts.</b></p>

<p align="center">
  <a href="../../actions/workflows/ci.yml"><img src="https://github.com/msbayindir/SefaVoice/actions/workflows/ci.yml/badge.svg?branch=main" alt="CI"></a>
  <img src="https://img.shields.io/badge/platform-Windows%2010%2F11%20x64-0078D6" alt="Windows 10/11 x64">
  <img src="https://img.shields.io/badge/Rust-stable-orange?logo=rust" alt="Rust">
  <img src="https://img.shields.io/badge/license-MIT-green" alt="MIT">
  <img src="https://img.shields.io/badge/status-pre--release-yellow" alt="pre-release">
</p>

<p align="center"><b>English</b> · <a href="README.tr.md">Türkçe</a></p>

<p align="center">
  <img src="docs/assets/how-it-works.svg" width="720" alt="Two PCs connected directly with encrypted audio; no server in between">
</p>

Encrypted, low-latency, **serverless** (peer-to-peer) voice chat for two people on Windows, written in Rust. Built for talking while gaming: natural sound first, no impact on the game's ping or FPS, and no dependence on a third-party service.

No accounts. No telemetry. No audio recording. By default the app makes no request to any outside server.

> **Status: early development (pre-release).** The core works in automated tests and on one real PC in local loopback. On 2026-12-14 the first real call was made: an Apple Silicon Mac and a Windows PC in two different homes, connected directly (NAT hole punching, no router changes) and talked for about 10 minutes without problems, as reported by the two users. Nothing was measured in that call, and it is a single pair of networks. Not ready for everyday use. Live status: [docs/STATUS.md](docs/STATUS.md) (Turkish).

## 🎯 Why

Mainstream voice apps route audio through a company's servers, require an account, and run a browser engine in the background. SefaVoice aims for the opposite:

- **Direct connection.** Audio travels between the two computers; there is no server in the middle.
- **End-to-end encrypted.** QUIC / TLS 1.3 with the peer's key pinned. No home-made cryptography (quinn + rustls + ring).
- **Verified pairing.** A copy-paste invite code, then both sides compare four words before the peer is trusted.
- **Lightweight.** Pure Rust; no Electron, no browser engine, no extra runtime. The UI does not draw while hidden.
- **Portable.** A single folder, no installer.

## ✅ What works today

Each item below is implemented, independently reviewed, and green on Windows CI. "Works" here means *in automated tests* unless stated otherwise.

| Area | State |
|---|---|
| Audio I/O | WASAPI capture and playback, 48 kHz, MMCSS-registered audio threads |
| Codec & buffering | Opus 48 kHz / 20 ms, jitter buffer, packet-loss concealment |
| Transport | QUIC datagrams over TLS 1.3, pinned peer keys, bounded lock-free queues |
| Pairing | One-time invite code, four-word verification on both sides, encrypted local key store (DPAPI) |
| Calling again | Call your paired peer without a new code; last known addresses are stored encrypted |
| Getting through NAT | Two-way invite/response codes with simultaneous dialing (UDP hole punching); automatic reconnect for up to 60 s |
| External address lookup | Optional single STUN query (off by default; once you opt in the choice is remembered until you untick it; default server `stun.cloudflare.com:3478`, editable) |
| Noise reduction | Classical DSP chain (high-pass → noise suppression → gain control → limiter), on by default, switchable during a call; measured on synthetic signals only so far |
| Controls | Mute and deafen, with the rule that nothing captured while muted is ever sent |
| Bad networks | Adaptive jitter buffer, bitrate steps (64 → 24 kbit/s) and Opus FEC; tuned in simulation only, can be switched off in the settings file |
| Push-to-talk & Windows shell | Push-to-talk on a keyboard key or mouse side button (closes the microphone when focus moves to an elevated window or the lock screen), system tray, single instance, optional start with Windows (off by default) |
| Full UI | Native window (egui) in Turkish or English with two tabs — Call (pairing wizard, one screen per call state) and Settings (trust, statistics and diagnostics under Advanced); device selection, microphone level meter, offline microphone test; unmeasured values are shown as "—" |
| Packaging | Portable folder built by CI: statically linked exe, embedded manifest (no elevation), hardened DLL search, third-party license notices, SHA-256 list; no local build paths in the binary |

Real-device evidence so far is a single machine: a 30-minute local loopback run with zero underruns, overruns, or missed deadlines. Details and method: [docs/HANDOFF.md](docs/HANDOFF.md).

## 🚧 Not done yet

- **More real-world calls.** One two-home call has worked (see status above); other networks, long calls, bad connections, headset changes and the rest of the manual checklists are still open.
- **AI-assisted noise suppression and echo cancellation** — next. In the first real call the light classical chain sounded clean, but keyboard and mouse clicks came through.
- **Systematic checks on a real Windows PC.** The portable folder and the UI were used for the first real call, but push-to-talk, tray, start-with-Windows and the manual checklists have not been gone through.
- Game impact (ping/FPS) measurement, and tuning of the adaptive network logic on a real connection.
- Code signing and an installer.

## ⚠️ Known limits

- Windows 10/11 x64 only.
- Exactly two people. No group calls.
- Hole punching does not work between some NAT types (for example when both sides are behind carrier-grade NAT). There is **no relay server**; that is a deliberate choice, not an oversight. See [ADR-002](docs/adr/ADR-002-baglanti-ve-davet.md), Appendix B.
- Binaries are not code-signed. Windows Smart App Control may block them.
- No independent security audit has been performed. Do not rely on this for sensitive communication.

## 🚀 Try it

Pre-release builds are produced by CI: open the latest green **ci** run under [Actions](../../actions) and download the `sefavoice-portable-windows-x64` artifact: a folder with `SefaVoice.exe`, a read-me (`BENİOKU.txt`, Turkish), license notices and a `SHA256SUMS` file. (`sefavoice-dev-windows-x64` is a developer build with the `call.exe` test tool.) Artifacts expire after 30 days and need a GitHub login.

Both people must use the same build.

**macOS trial (Apple Silicon):** CI runs also produce `sefavoice-macos-arm64-trial`, an unsigned (ad-hoc signed) `SefaVoice.app` for macOS 14.2 or later, with a Turkish read-me covering the Gatekeeper steps. It has push-to-talk and shortcut keys through a listen-only event tap (needs the macOS "Input Monitoring" permission, asked only when you press the button; written and CI-compiled but **not yet tried on a real Mac**), and no tray icon or start-at-login. On a real M1 Mac it has so far been used for the microphone test and the first real call only; the rest of its manual checklist is open. For a Mac–Windows call, take both artifacts from the same run. See [ADR-011](docs/adr/ADR-011-macos-deneme-surumu.md).

## 🛠️ Build from source

Requirements: Windows 10/11 x64, Rust (the version pinned in [rust-toolchain.toml](rust-toolchain.toml), MSVC toolchain), Visual Studio Build Tools (C/C++), and CMake (for Opus).

```
cargo build --release --locked
```

The checks CI runs on every push:

```
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
cargo build --release --locked
cargo deny check
cargo audit
```

A quick local audio check without a second person (you hear your own microphone through the full encrypted pipeline):

```
target\release\call.exe --local --secs 60
```

## 🤖 How it is developed

The project is built with AI agents under a strict process:

1. Every piece of work is defined by a **task file**: scope, allowed files, acceptance criteria — [docs/tasks/](docs/tasks/).
2. An implementer agent writes and tests the code.
3. A **separate** agent that did not write the code reviews it independently. It reports findings and never changes code.
4. A task is not accepted while a critical or high-severity finding is open. Findings and decisions are logged in [docs/REVIEW.md](docs/REVIEW.md).
5. CI results and real-device results are reported separately. A test that was not run is never recorded as passed.

Architecture decisions are in [docs/adr/](docs/adr/); the threat model is in [docs/SECURITY.md](docs/SECURITY.md).

**Language note:** the project documentation and older commit messages are in Turkish. New commit messages are in English.

## 🗂️ Repository layout

| Path | Contents |
|---|---|
| `crates/sv-app` | The application (window, clipboard) |
| `crates/sv-engine` | Audio pipeline and session state machine |
| `crates/sv-net` | QUIC transport, invites, NAT traversal, STUN |
| `crates/sv-audio-io` | WASAPI capture and playback |
| `crates/sv-codec`, `crates/sv-jitter` | Opus and the jitter buffer |
| `crates/sv-dsp`, `crates/sv-dsp-core`, `crates/sv-ai` | Audio processing and noise suppression |
| `crates/sv-secrets` | Encrypted identity and peer record |
| `crates/sv-core` | Shared contracts and types |
| `crates/sv-tools` | Test and measurement tools (`call`, `loopback`, …) |
| [fuzz/](fuzz/) | Fuzz targets for every parser of untrusted input |
| [docs/](docs/) | Plan, architecture, decisions (ADR), security, test plan, status |
| [spikes/](spikes/) | Throwaway experiments used to validate the design, with results |

## 🔒 Security

If you find a security issue, please use GitHub's **Report a vulnerability** feature instead of opening a public issue.

## 📄 License

[MIT](LICENSE). Dependencies remain under their own licenses.
