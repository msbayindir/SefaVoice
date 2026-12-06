# T000 / S1 — sonuç (BLOCKED)

**Durum: ÇALIŞTIRILAMADI — ortam engeli (Windows Smart App Control).** Hiçbir S1 ölçütü ölçülmedi.

## Engel
- Tarih: 2026-12-06. PC-A: Ryzen 7 7800X3D, 31 GB, Windows 11 Pro 10.0.26300, Rust 1.100.1 (msvc).
- `cargo build` ilk build script'i çalıştırırken durdu:
  `error: failed to run custom build command for proc-macro2 v1.0.107 ... Uygulama Denetimi ilkesi bu dosyayı engelledi. (os error 4551)`
  (aynı hata `getrandom 0.4.3`, `libc 0.2.191` build script'lerinde de).
- `HKLM\SYSTEM\CurrentControlSet\Control\CI\Policy` (yalnızca okundu): `VerifiedAndReputablePolicyState = 1` (Smart App Control **zorlama** kipinde).
- CodeIntegrity/Operational olay 3077 + 3118 "Smart App Control Block": `cargo.exe`, `...\SefaVoice-build\s1\debug\build\proc-macro2\...\build_script_build.exe` yüklemeye çalıştı, imza düzeyi gereksinimini karşılamadı.
- Sonuç: bu makinede yerelde derlenen **hiçbir** imzasız Rust çalıştırılabiliri (build script, test ikilisi, spike ikilisi) çalışamaz. `cargo check` de build script çalıştırdığı için mümkün değil.
- Not: `$env:LOCALAPPDATA` bu oturumda MSIX sanallaştırmasıyla `AppData\Local\Packages\Claude_pzs8sxrjxfjjc\LocalCache\Local\...` altına yönleniyor.

## Hazır olanlar
- `Cargo.toml` (bağımsız proje, boş `[workspace]`), çözümlenmiş `Cargo.lock`. Çözülen sürümler: quinn 0.11.12, quinn-proto 0.11.19, rustls 0.23.48, rustls-webpki 0.103.17, ring 0.17.14, rcgen 0.13.2, x509-parser 0.16.0, tokio 1.54.1, rand 0.8.8.
- `src/main.rs` yer tutucu; spike kodu engel kalkınca yazılıp koşulacak.

## Kaynak düzeyinde gözlemler (çalıştırma değil)
- quinn-proto 0.11.19 `crypto/rustls.rs`: `peer_identity()` = rustls `peer_certificates()` → eşin anahtarı TLS oturumundan alınabilir (ARCHITECTURE §4 kuralına uygun).
- quinn-proto `RandomConnectionIdGenerator::default()` CID uzunluğu **8 B** (kaynak; tel üzerinde ölçülmedi).

## İki-NAT ölçütü
ÇALIŞTIRILAMADI (ikinci PC ve NAT çifti yok; ayrıca derleme engeli). Elle koşu talimatı spike kodu yazıldıktan sonra eklenecek.
