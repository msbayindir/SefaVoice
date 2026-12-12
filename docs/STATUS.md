# SefaVoice — durum

Son güncelleme: 2026-12-12 (bulut oturumu) · Aşama: **T001, T002 (kısmi), T003 (kısmi), T004 (kısmi), T005 (kısmi), T006 (kısmi) kabul edildi; sıradaki T010 (modem ayarsız bağlanma; kullanıcı kararıyla T007/M1'den öne alındı), ardından T007 (M1).** Çalışma dalı `main-rqaht3` (bulut oturumu yalnız buna push edebilir; CI `main-*` dallarında koşar). DFN3/tract workspace'ten çıkarıldı ([ADR-005 Ek B](adr/ADR-005-dsp-ve-ai.md)). Kullanıcının toplu kodlama onayı (T000–T014) geçerli; durulacak yerler: SAC, iki-PC testleri, modem/firewall, dış servis, ücret. Ayrıntı [HANDOFF](HANDOFF.md) "Güncel devir".

Ürün kodu yok. Ortam (PC-A): Ryzen 7 7800X3D, 31 GB RAM, rustc 1.100.1, cmake 4.4.4, MSVC 14.50 (VS 2026), Windows SDK 10.0.26100. Rust ve cmake 2026-12-06'da kullanıcı onayıyla winget üzerinden kuruldu. Depo `git init` edildi, commit yok.

Süreç sapmaları: (1) T000 yetkili dosyalarına entegratör kararıyla `.github/workflows/spikes-{net,dsp,win}.yml` ve kök `.gitignore` eklendi; ajanlara yalnızca kendi `t000/*` dallarına commit/push izni verildi (kullanıcının GitHub/CI talebi üzerine). (2) Spike sonuçları ortak `spikes/README.md` yerine her spike'ın kendi `RESULT.md` dosyasına yazılır (paralel ajanların aynı dosyaya yazmaması için); özet Fable tarafından derlenir.

| ID | Görev | Durum | Sahip | Commit/diff | Ölçüm | Blocker | Sonraki adım |
|---|---|---|---|---|---|---|---|
| T000 | Risk spike'ları S1–S6 | **ACCEPTED (kısmi)** — S1, S2, S4, S5 karar kuralları sonuçlandı; **S3 ve S6 sonuçsuz** (gerçek GPU/ses cihazı yok) | 3 × `sv-implementer`; 2 × `sv-reviewer` (KRİTİK 0, YÜKSEK 0) | `main` `958a198` (`t000/net`, `t000/dsp`, `t000/win` birleştirildi) | Yalnız CI runner'ı, PC-A/PC-B değil: [spikes/README.md](../spikes/README.md) | PC-A'da Smart App Control → yerel derleme/koşu yok ([ADR-009 Ek A](adr/ADR-009-paketleme.md)); derleme/test GitHub Actions'ta (gizli depo `msbayindir/SefaVoice`) | Devredilenler: S6 gerçek cihaz → T002'nin ilk işi; S3 gerçek GPU/tray → T006/T011; S1 gerçek LAN → T006, iki-NAT → T010; S2 gerçek ağ → T007 |
| T001 | Workspace, CI, `sv-core` sözleşmeleri | **ACCEPTED** | `sv-implementer`; `sv-reviewer` 2 tur (KRİTİK 0, YÜKSEK 0) | `main-rqaht3` `7d9d5ed` | Ölçüm yok. CI 47718798761 (windows-latest, PC-A/PC-B değil): 7 kapı + dumpbin + olumsuz örnekler geçti | — | Ertelenenler [REVIEW](REVIEW.md): T001-O1 (T010), Y1 (T002/T004/T005), Y2, Y3 (T006), D12 (T013) |
| T002 | Ses G/Ç + yerel loopback | **ACCEPTED (kısmi)** — kod kabul; **gerçek cihaz kriterleri ÇALIŞTIRILMADI** | `sv-implementer`; `sv-reviewer` 2 tur (KRİTİK 0, YÜKSEK 0) | `main-rqaht3` `b3e23f2` | Gerçek cihaz ölçümü yok. CI 47725688983 (windows-latest, ses cihazı yok): 7 kapı; sahte arka uçla 55 + 4 test | Kullanıcının PC'sinde elle test (SAC kararına bağlı) | [REVIEW](REVIEW.md) T002-GC; T005'i engellemez, M1'i (T007) engeller |
| T003 | Codec, jitter buffer, resampler | **ACCEPTED (kısmi)** — kod kabul; gerçek konuşmayla ölçüm ve önbelleksiz MSVC derlemesi DOĞRULANMADI | `sv-implementer`; 3 ayrı `sv-reviewer` turu (KRİTİK 0, YÜKSEK 0, ORTA 0 açık) | `main-rqaht3` `43dc351` | Gerçek ses/ağ ölçümü yok. CI 47796922055 (windows-latest): 7 kapı + supply-chain; benzetim sayıları [REVIEW](REVIEW.md) "T003" | — | [REVIEW](REVIEW.md): T003-GK, D1, D3, D4, D5 |
| T004 | Kimlik, davet, güvenli transport | **ACCEPTED (kısmi)** — kod kabul; 1 saatlik fuzz bağımsız DOĞRULANMADI, paket yakalama ÇALIŞTIRILMADI | `sv-implementer`; `sv-reviewer` 2 tam + 1 dar tur (KRİTİK 0, YÜKSEK 0) | `main-rqaht3` `323d998` | Gerçek ağ ölçümü yok. CI 47741849440 (windows-latest, PC-A/PC-B değil): 7 kapı + supply-chain; sel/işgal/TX gecikme sayıları [REVIEW](REVIEW.md) "T004" | — | [REVIEW](REVIEW.md): T004-FZ, PC, O7, O8, D1–D10, SC; TX uyandırma istisnası kullanıcıca onaylandı (2026-12-07) |
| T005 | Pipeline + yerel QUIC loopback | **ACCEPTED (kısmi)** — kod kabul; **gerçek cihaz kriterleri ÇALIŞTIRILMADI** (gerçek mikrofon→kulaklık, 30 dk, ağızdan-kulağa ölçümü) | `sv-implementer` (`05f898f` + 2 düzeltme turu); 3 ayrı `sv-reviewer` turu (3. tur: KRİTİK 0, YÜKSEK 0, ORTA 0) | `main-rqaht3` `1873391` | CI 47841355217 yeşil (windows-latest, ses cihazı yok): `call --expect-clean` 2/2 CLEAN, MMCSS TX/RX Registered (Pro Audio). Benzetim (sahte cihaz + 30 ms kablo, gerçek donanım değil): uçtan uca p50 137,7 ms; tel ≈95 kbps (tahmin +%5,6) | Kullanıcının PC'sinde elle test (SAC kararına bağlı) | [REVIEW](REVIEW.md) T005-GC ve T005-D1…D5; M1'i (T007) engeller, T006 kodlamasını engellemez |
| T006 | Durum makinesi, eşleşme, asgari UI, LAN görüşmesi | **ACCEPTED (kısmi)** — kod kabul; **iki-PC kriterleri ÇALIŞTIRILMADI** (LAN görüşmesi, paket yakalama, gizli pencerede ses). ORTA-3 (eş adresini kalıcı saklama) kullanıcı kararı bekliyor | `sv-implementer` (2 düzeltme turu); 3 ayrı `sv-reviewer` turu (3. tur: KRİTİK 0, YÜKSEK 0) | `main-rqaht3` `411be85` | CI 47877745272 yeşil (windows-latest, ses cihazı yok): `sefavoice.exe` 17,9 MB, VC/UCRT bağımlılığı yok; session_fsm 31, session_quic 6, privacy 13; pano testi koştu; `call --expect-clean` 2/2 CLEAN. Ölçüm yok | Kullanıcı + kardeşi (iki PC), SAC kararı | [REVIEW](REVIEW.md) T006-GC, T006-O3 ve T006-D…; M1'i (T007) engelleyen: elle testler |
| T007 | İnternet görüşmesi — M1 kapısı | BEKLİYOR — kullanıcı kararı 2026-12-12: modeme dokunulmayacak, M1 T010'dan sonra koşulur. Hazırlık kodu (`d82d17c`) bağımsız incelemede. İki-PC koşuları ÇALIŞTIRILMADI | — | — | — | T006; ağ türü kontrolü (PLAN §7.2) | — |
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
[REVIEW.md](REVIEW.md) "Açık kalemler": N7 ve N8 T004 incelemesinde kapandı; N9, N10 T005 incelemelerinde ayrıca ele alınmadı; T008/T009 başlangıcında doğrulanacak.
