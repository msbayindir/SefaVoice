# SefaVoice — durum

Son güncelleme: 2026-12-06 · Aşama: **Faz 0 — T000 spike'ları sürüyor.** Kullanıcı 2026-12-07'de **T000–T014'ün tümü için kodlamaya toplu onay** verdi ("Hepsine onay"): aşamalar arasında sorulmaz, yalnızca gerçek kullanıcı kararlarında (SAC, iki-PC testleri, modem/firewall, dış servis, ücret) durulur. Bağımsız inceleme ve "Fable kod yazmaz" kuralı aynen geçerli. SAC kararı kullanıcı tarafından gerçek cihaz testlerine ertelendi.

Ürün kodu yok. Ortam (PC-A): Ryzen 7 7800X3D, 31 GB RAM, rustc 1.100.1, cmake 4.4.4, MSVC 14.50 (VS 2026), Windows SDK 10.0.26100. Rust ve cmake 2026-12-06'da kullanıcı onayıyla winget üzerinden kuruldu. Depo `git init` edildi, commit yok.

Süreç sapmaları: (1) T000 yetkili dosyalarına entegratör kararıyla `.github/workflows/spikes-{net,dsp,win}.yml` ve kök `.gitignore` eklendi; ajanlara yalnızca kendi `t000/*` dallarına commit/push izni verildi (kullanıcının GitHub/CI talebi üzerine). (2) Spike sonuçları ortak `spikes/README.md` yerine her spike'ın kendi `RESULT.md` dosyasına yazılır (paralel ajanların aynı dosyaya yazmaması için); özet Fable tarafından derlenir.

| ID | Görev | Durum | Sahip | Commit/diff | Ölçüm | Blocker | Sonraki adım |
|---|---|---|---|---|---|---|---|
| T000 | Risk spike'ları S1–S6 | **BLOCKED** (S1–S6; üç ajan da raporladı, ölçüm yok; S3/S4/S6 kodu yazıldı ama hiç derlenmedi) | 3 × `sv-implementer` (S1+S2 · S3+S6 · S4+S5) | — | Yok | **Smart App Control (PC-A, zorlama kipi)** yerelde derlenen imzasız ikilileri engelliyor: `cargo build` build script'te `os error 4551`. Fable doğruladı: `VerifiedAndReputablePolicyState = 1`, CodeIntegrity olayları 3077/3118. Engelleme tutarsız: bağımlılıksız hello-world bir ajanda çalıştı, diğerinde engellendi | **Kullanıcı kararı (2026-12-07): GitHub Actions.** Gizli depo `msbayindir/SefaVoice`, ilk commit `1f77c72`. Üç ajan `t000/net`, `t000/dsp`, `t000/win` dallarında, kendi workflow dosyalarıyla, CI'da derleyip çalıştırıyor (ajan başına en çok 8 koşu). CI sayıları runner donanımına aittir, PC-A/PC-B kabul ölçümü değildir. Gerçek ses cihazı, GPU, tray tıklaması ve iki-NAT ölçümleri CI'da yapılamaz → SAC kararına kadar açık |
| T001 | Workspace, CI, `sv-core` sözleşmeleri | PLANNED | — | — | — | T000 | — |
| T002 | Ses G/Ç + yerel loopback | PLANNED | — | — | — | T001 | — |
| T003 | Codec, jitter buffer, resampler | PLANNED | — | — | — | T001 | — |
| T004 | Kimlik, davet, güvenli transport | PLANNED | — | — | — | T001 | — |
| T005 | Pipeline + yerel QUIC loopback | PLANNED | — | — | — | T002–T004 | — |
| T006 | Durum makinesi, eşleşme, asgari UI, LAN görüşmesi | PLANNED | — | — | — | T005 | — |
| T007 | İnternet görüşmesi — M1 kapısı | PLANNED | — | — | — | T006; ağ türü kontrolü (PLAN §7.2) | — |
| T008 | DSP zinciri + AI bake-off | PLANNED | — | — | — | T007 | — |
| T009 | Uyarlamalı jitter/bitrate/FEC, kayma | PLANNED | — | — | — | T007 | — |
| T010 | NAT geçişi ve yeniden bağlanma | PLANNED | — | — | — | T007 | — |
| T011 | Windows platformu, PTT, tray | PLANNED | — | — | — | T007 | — |
| T012 | Tam UI | PLANNED | — | — | — | T008–T011 | — |
| T013 | Sertleştirme, performans, paketleme | PLANNED | — | — | — | T012 | — |
| T014 | İki PC kabul testi + soak | PLANNED | — | — | — | T013 | — |

## Kullanıcıdan beklenenler
- **Engelleyici:** Smart App Control kararı (yukarıdaki T000 blocker'ı). Aynı engel imzasız `SefaVoice.exe` için de geçerli → ADR-009 varsayımı PC-A'da gözlemle çürüdü; ADR güncellemesi T000 triage'ında.
- T007'den önce: iki evin ağ türü ([PLAN §7.2](PLAN.md) kontrolü).
- Engelleyici değil: ikinci PC'nin işlemcisi; iki tarafın kulaklık/mikrofon türü.

## Açık denetim kalemleri
[REVIEW.md](REVIEW.md) "Açık kalemler": N7 (yüksek) ve N8–N11 (orta) düzeltmeleri plana yazıldı, bağımsız doğrulama T000/S1 ve T004 incelemesinde.
