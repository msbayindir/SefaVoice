<p align="center">
  <img src="docs/assets/logo.svg" width="112" alt="SefaVoice logo">
</p>

<h1 align="center">SefaVoice</h1>

<p align="center"><b>Private, low-latency voice chat for two. No audio server. No accounts.</b></p>

<p align="center">
  <a href="../../actions/workflows/ci.yml"><img src="https://github.com/msbayindir/SefaVoice/actions/workflows/ci.yml/badge.svg?branch=main" alt="CI"></a>
  <img src="https://img.shields.io/badge/platform-Windows%2010%2F11%20x64-0078D6" alt="Windows 10/11 x64">
  <img src="https://img.shields.io/badge/macOS-Apple%20Silicon%20trial-lightgrey?logo=apple" alt="macOS Apple Silicon trial">
  <img src="https://img.shields.io/badge/Rust-stable-orange?logo=rust" alt="Rust">
  <img src="https://img.shields.io/badge/license-MIT-green" alt="MIT">
  <img src="https://img.shields.io/badge/status-pre--release-yellow" alt="pre-release">
</p>

<p align="center"><b>English</b> · <a href="README.tr.md">Türkçe</a></p>

<p align="center">
  <img src="docs/assets/how-it-works.svg" width="720" alt="Two PCs connected directly with encrypted audio; no server in between">
</p>

Encrypted, low-latency, peer-to-peer voice chat for two people on Windows, written in Rust: audio goes directly between the two computers, never through a server. Built for talking while gaming, with these goals in order: natural sound, low impact on the game's ping and FPS, low latency. **These are design goals; latency, CPU/RAM use and game impact have not been measured on real devices yet.**

No accounts. No telemetry. No audio recording. By default the app makes no request to any outside server. To connect two different homes you will usually need to switch on the optional external-address lookup (one STUN query to a public server, see *Privacy limits* below).

> **Status: early development (pre-release).** The core works in automated tests and on one real PC in local loopback. On 2026-12-14 the first real call was made: an Apple Silicon Mac and a Windows PC in two different homes, connected directly (NAT hole punching, no router changes) and talked for about 10 minutes without problems, as reported by the two users. Nothing was measured in that call, and it is a single pair of networks. Not ready for everyday use. Live status: [docs/STATUS.md](docs/STATUS.md) (Turkish).

## 👀 What you will see

No sign-up screen, no server list, no friends list. A small window with two tabs, **Call** and **Settings**, in English or Turkish.

1. **First start: pair once.** The Call tab asks one question: *"I will invite"* or *"I got an invite"*. Then it asks whether you are in the same home or live apart, and walks you through the steps one screen at a time. You send each other a code over any chat app, and both of you compare four words on screen before the other side is trusted. Until both of you have confirmed the words, your microphone stays off; to read the words aloud you hold the *"Hold to talk"* button in the window. You only do this once.
2. **Every day after that: one button.** Press **Call**. If the other person has *"Stay ready for calls"* switched on, their app beeps and they accept; no code is exchanged again. Audio never starts before the call is accepted.
3. **In a call.** A status line with the call time, a one-word connection quality (*Good / Fair / Poor*), your microphone level, and two buttons: mute and deafen.
4. **Settings.** Microphone and headphone choice, a microphone test that works without the other person, noise reduction (light, strong, or the optional AI mode), push-to-talk and shortcut keys, language. Addresses, statistics and diagnostics are folded away under *Advanced*; most people never open it.

<table>
  <tr>
    <td align="center"><img src="docs/assets/screenshots/en-01-call.png" width="330" alt="First start: pair once"><br><sub>First start: pair once</sub></td>
    <td align="center"><img src="docs/assets/screenshots/en-02-wizard-place.png" width="330" alt="The wizard asks one thing at a time"><br><sub>The wizard asks one thing at a time</sub></td>
  </tr>
  <tr>
    <td align="center"><img src="docs/assets/screenshots/en-03-settings.png" width="330" alt="Settings: devices and noise reduction"><br><sub>Settings: devices and noise reduction</sub></td>
    <td align="center"><img src="docs/assets/screenshots/en-04-settings-keys.png" width="330" alt="Settings: microphone test, push-to-talk, shortcuts"><br><sub>Settings: microphone test, push-to-talk, shortcuts</sub></td>
  </tr>
  <tr>
    <td align="center"><img src="docs/assets/screenshots/dark-01-call.png" width="330" alt="Dark appearance (Turkish interface)"><br><sub>Dark appearance, follows your system (shown in Turkish)</sub></td>
    <td align="center"><img src="docs/assets/screenshots/dark-03-settings.png" width="330" alt="Settings in the dark appearance (Turkish interface)"><br><sub>Settings in the dark appearance (shown in Turkish)</sub></td>
  </tr>
</table>

<sub>Real screenshots of the Windows build, taken automatically on a CI machine (<a href=".github/workflows/screenshots.yml">workflow</a>); nothing is drawn or edited. The in-call screen is not shown yet because it needs a real call.</sub>

## 🎯 Why

Mainstream voice apps route audio through a company's servers, require an account, and run a browser engine in the background. SefaVoice aims for the opposite:

- **Direct connection.** Audio travels between the two computers; there is no audio server in the middle.
- **End-to-end encrypted.** QUIC / TLS 1.3 with the peer's key pinned. No home-made cryptography (quinn + rustls + ring).
- **Verified pairing.** A copy-paste invite code, then both sides compare four words before the peer is trusted.
- **Lightweight by design.** Pure Rust; no Electron, no browser engine, no extra runtime. The UI does not draw while hidden. (CPU and memory use are not measured yet.)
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
| Easier calling | Optional "Stay ready for calls" (off by default): the paired peer can ring you with a system beep, and nothing is sent until you accept — there is no auto-accept. A short, unauthenticated "address code" as a fallback when the stored address is stale. Not yet tried between two homes |
| External address lookup | Optional single STUN query (off by default; once you opt in the choice is remembered until you untick it; default server `stun.cloudflare.com:3478`, editable) |
| Noise reduction | Classical DSP chain (high-pass → noise suppression → gain control → limiter), on by default, switchable during a call. Light (default), a strong mode aimed at keyboard and mouse noise, and an optional **High (AI)** mode (DeepFilterNet3 running on your own computer, no network). In the first real game session the strong mode still let clicks and chair creaks through. On test recordings the AI mode nearly removes such sounds between words but only slightly reduces them while you are speaking; it adds about 43 ms of delay and has not been tried in a real call yet |
| Controls | Mute and deafen, with the rule that nothing captured while muted is ever sent |
| Bad networks | Adaptive jitter buffer, bitrate steps (64 → 24 kbit/s) and Opus FEC; tuned in simulation only, can be switched off in the settings file |
| Push-to-talk & Windows shell | Push-to-talk on a keyboard key or mouse side button (closes the microphone when focus moves to an elevated window or the lock screen), system tray, single instance, optional start with Windows (off by default) |
| Full UI | Native window (egui) in Turkish or English with two tabs — Call (pairing wizard, one screen per call state) and Settings (trust, statistics and diagnostics under Advanced); device selection, microphone level meter, offline microphone test; unmeasured values are shown as "—" |
| Packaging | Portable folder built by CI: statically linked exe, embedded manifest (no elevation), hardened DLL search, third-party license notices, SHA-256 list; no local build paths in the binary |

Real-device evidence so far is a single machine: a 30-minute local loopback run with zero underruns, overruns, or missed deadlines. Details and method: [docs/HANDOFF.md](docs/HANDOFF.md).

## 🚧 Not done yet

- **More real-world calls.** One two-home call has worked (see status above); other networks, long calls, bad connections, headset changes and the rest of the manual checklists are still open.
- **Echo cancellation.** Use headphones; with loud headphones a little of your own voice can come back.
- **Seeing the new UI on real screens.** The two-tab UI, the English texts, "Stay ready", the address code and macOS push-to-talk are implemented, reviewed and green in CI, but have not been used on real devices yet.
- **Systematic checks on a real Windows PC.** The portable folder and the UI were used for the first real call, but push-to-talk, tray, start-with-Windows and the manual checklists have not been gone through.
- Game impact (ping/FPS) measurement, and tuning of the adaptive network logic on a real connection.
- Code signing and an installer.

## 🔒 Privacy limits

What the design guarantees, and what it cannot:

- Audio is encrypted between the two computers and does not pass through any server. There is no account and nothing is sent to the authors.
- **The other person learns your IP address.** That is how a direct connection works; only a relay server could hide it, and there is none.
- **If you switch on the external-address lookup, the STUN server (default `stun.cloudflare.com`) sees your IP address and the time of the query.** It never sees audio. Between two homes this option is usually needed, so "no server at all" is true only on the same network or with a reachable address.
- **Invite, response and address codes contain your network addresses** (including addresses inside your home network). Send them only to the person you are pairing with.
- Pairing is only as safe as the four-word check: if you confirm without comparing the words, an attacker who intercepted the invite is not detected.
- The downloads are not code-signed; the SHA-256 list detects a damaged download but does not prove who published it.

## ⚠️ Known limits

- Windows 10/11 x64 is the main target. macOS (Apple Silicon, 14.2+) is an unsigned trial build.
- Exactly two people, and one saved contact. No group calls.
- IPv6 is optional and off by default (Settings → Connection; it only helps if both sides have IPv6, and it has not yet been tested over a real IPv6 internet connection). Networks that block UDP (some school and company networks) do not work.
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
