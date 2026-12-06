# S4 — Opus (T000) — SONUÇ: ÇALIŞTIRILAMADI (ortam engeli)

Tarih: 2026-12-06 · PC-A: Ryzen 7 7800X3D, 31 GB, Windows 11 Pro 10.0.26300 · rustc 1.100.1, cargo 1.100.1, cmake 4.4.4, MSVC 14.50

## Engel
PC-A'da **Smart App Control (SAC) zorlama kipinde** (`HKLM\SYSTEM\CurrentControlSet\Control\CI\Policy\VerifiedAndReputablePolicyState = 1`, salt okunarak sorgulandı).
Yerelde derlenen her imzasız `.exe` engelleniyor:

- `opusic-sys v0.7.9` derleme betiği (`build_script_build.exe`) çalıştırılamadı:
  `Uygulama Denetimi ilkesi bu dosyayı engelledi. (os error 4551)`.
  CodeIntegrity/Operational olay 3077/3033/3118, Policy ID `{0283ac0f-fff1-49ae-ada1-8a933130cad6}` (SAC).
- Bağımlılıksız bir "hello world" (`spikes/s5-dsp-ai`, aynı gün) de aynı hatayla engellendi → sorun opus'a özgü değil; hiçbir Rust test/ikili PC-A'da çalışmıyor.
- Aynı olay günlüğünde S1'in derleme betikleri de (proc-macro2, libc, getrandom, …) engellenmiş görünüyor.

Sistem ayarı değiştirmek yetkim dışında; durdum.

## Ölçülmeden tespit edilenler (kaynak okuma, çalıştırma yok)
| Kalem | Bulgu |
|---|---|
| `opus` | 0.4.0, MIT/Apache-2.0; `opusic-sys = "0.7.3"`'e bağlı |
| `opusic-sys` | 0.7.9 çözüldü, BSD-3-Clause; varsayılan `bundled` (cmake) |
| Gömülü libopus | `opus/package_version` = **1.6.1** (çalışma zamanı sürüm dizesi ÖLÇÜLMEDİ) |
| cmake uyumu | libopus `cmake_minimum_required(VERSION 3.16)` → cmake 4.x politika sorunu beklenmez (configure hiç çalışmadı, DOĞRULANMADI) |
| DRED/OSCE/Deep PLC | `opus` 0.4 sarmalayıcıda CTL **yok** (kaynakta `TODO(#5): OPUS_SET/GET_DRED_DURATION`, `OPUS_SET_DNN_BLOB`). `opusic-sys` ham FFI sunuyor: `OPUS_SET_DRED_DURATION_REQUEST`, `opus_dred_*`, `OPUS_SET_OSCE_BWE_REQUEST`; cargo feature'ları `dred`, `osce` (cmake `OPUS_DRED`/`OPUS_OSCE`; ikisi de `ENABLE_DEEP_PLC` açar). DNN ağırlıkları kaynak olarak gömülü (`opus/dnn/*_data.c`: dred_rdovae_enc/dec, fargan, plc, lace, nolace, bbwenet) → derleme zamanı indirme gerekmiyor gibi görünüyor (derlenmedi, DOĞRULANMADI) |

## Hazır kod (çalıştırılmadı, derlenmedi)
`src/main.rs`, `src/toc.rs`, `src/signals.rs`: 2 uygulama × 5 bitrate × FEC{0,1} × plp{0,5,10,20} matrisi; TOC mod/bant histogramı; SILK başlığındaki LBRR bayrağının range-decoder ile doğrudan okunması; her 10. paket düşürülerek `decode(fec=true)` ile PLC'nin SNR karşılaştırması; encode/decode µs (medyan/p99/maks); aday profiller için 5×3000 frame tekrar; `--features dred,osce` ile ham CTL yoklaması. SAC çözülünce:

```
$env:CARGO_TARGET_DIR = "$env:LOCALAPPDATA\SefaVoice-build\s4"
cargo test --release
cargo run --release -- results
cargo run --release --features dred,osce -- results-dnn --probe-only
```
Sinyaller sentetiktir (konuşma DEĞİL).
