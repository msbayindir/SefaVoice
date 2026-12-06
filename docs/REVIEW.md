# SefaVoice — Bağımsız denetim kaydı

Bu dosya plan ve (ileride) kod incelemelerinin kaydıdır: önem, kanıt, Fable kararı, çözüm durumu, yeniden denetim.

## Açık kalemler
| ID | Önem | Kalem | Nerede kapanacak | Durum |
|---|---|---|---|---|
| N7 | YÜKSEK | İki yönlü davette çapraz bağlantı ile davet tüketimi: düzeltme plana yazıldı, bağımsızca yeniden doğrulanmadı | T000/S1 geçme ölçütü + T004 incelemesi | AÇIK (doğrulama bekliyor) |
| N8–N11 | ORTA | Düzeltmeler plana yazıldı, yeniden denetlenmedi | T004 / T005 görev incelemeleri | AÇIK (doğrulama bekliyor) |

## Kod incelemeleri
_Henüz kod yok; görev başına inceleme kayıtları buraya eklenecek._

## Plan denetimi (2026-12-06)

### P1 Mimari denetim (Plan ajanı, Opus)
| ID | Önem | Bulgu | Fable kararı | İşlendiği yer |
|---|---|---|---|---|
| F01 | KRİTİK | RX pipeline'ı hangi saatin sürdüğü tanımsız | Kabul | ADR-006, §3.2 |
| F02 | KRİTİK | Hole punch, rol ve çapraz bağlantı tasarımı yok | Kabul; yöntem seçimi S1'e bağlı | ADR-002, T000/S1 |
| F03 | YÜKSEK | Yeniden bağlanma yalnızca istemci göçüne dayanıyor | Kabul | ADR-002, §3.5 |
| F04 | YÜKSEK | Tıkanıklık denetiminin sabit hızlı sese etkisi | Kabul | ADR-001, S2 |
| F05 | YÜKSEK | Gecikme bütçesi eksik; 40 ms ulaşılamaz | Kabul; kullanıcıya açık not | §3.7 |
| F06 | YÜKSEK | 64 kbps ile FEC çelişkisi | Kabul; iki profil | ADR-004, S4 |
| F07 | YÜKSEK | Gizli paylaşılan dosyalar | Kabul | §3.1 |
| F08 | YÜKSEK | T005 çok büyük; ağ türü geç öğreniliyor | Kabul (T005–T007 bölündü, Faz 0 eklendi). "Ağ türünü şimdi sor" **kısmen**: kullanıcı bilinmediğini zaten belirtti → soru yerine 5 dk'lık kontrol adımı | §4, §7.2 |
| F09 | YÜKSEK | Nesnel olmayan kapılar | Kabul; iki eşik bilerek "sonra sabitlenecek" işaretli | §5 |
| F10 | YÜKSEK | Sürüm pazarlığı ve Auth baytları tanımsız | Kabul | §3.3, §3.4 |
| F11 | ORTA | AEC referans hizası; TX/RX önceliği | Kabul | ADR-005, §3.2 |
| F12 | ORTA | eframe/tray yaşam döngüsü doğrulanmamış | Kabul | ADR-007, S3 |
| F13 | ORTA | 16 kHz modeller doğal sese aykırı; model bütünlüğü | Kabul | ADR-005 |
| F14 | ORTA | Mute/deafen/PTT/DTX semantiği yok | Kabul | §3.6, ADR-003 |
| F15 | ORTA | Bekleyen yuva DoS'u | Kabul | §3.4 |
| F16 | ORTA | Log/hata politikası yok | Kabul | ADR-010 |
| F17 | DÜŞÜK | Raw Input ayrıntıları doğrulanmamış | Kabul | ADR-007, §7 |
| F18 | DÜŞÜK | Ducking tetikleyicisi | Kabul | ADR-003 |
| F19 | DÜŞÜK | Model kimliği iddiası | Kısmen: oturum modeli sistem bilgisinden; `opus` için reviewer beyanı eklendi | §1 |

### P2 Güvenlik denetimi (Explore ajanı, Opus)
| ID | Önem | Bulgu | Fable kararı | İşlendiği yer |
|---|---|---|---|---|
| S-01 | YÜKSEK | Daveti ilk okuyan sessizce kalıcı eşleşir | Kabul | §3.4 eşleşme, §3.5 |
| S-02 | YÜKSEK | İptal edilebilirlik tanımsız | Kabul | ADR-008 |
| S-03 | YÜKSEK | TLS doğrulayıcı tarifi yok | Kabul | §3.4, ADR-001 |
| S-04 | ORTA | HMAC tarifi eksik | Kabul | §3.4 |
| S-05 | ORTA | 0-RTT / oturum sürdürme | Kabul | ADR-001 |
| S-06 | ORTA | Auth öncesi yüzey ve DoS | Kabul | §3.3, §3.4 |
| S-07 | ORTA | mDNS gizliliği | Kabul | ADR-002 |
| S-08 | ORTA | Pano ve davet ömrü | Kısmen: biçim bayrakları ve 5 dk kabul; **yapıştırmadan sonra panoyu silme reddedildi** (kullanıcının panosuna müdahale; bayraklar + kısa ömür + tek kullanım yeterli) | ADR-002 |
| S-09 | ORTA | Hiçbir düzeyde sır loglanmamalı | Kabul | ADR-010 |
| S-10 | ORTA | Depo seçimi ve eş kaydı bütünlüğü | Kabul; DPAPI seçildi | ADR-008 |
| S-11 | ORTA | DLL arama sırası | Kabul | ADR-009 |
| S-12 | ORTA | Model bütünlüğü | Kabul | ADR-005 |
| S-13 | ORTA | Yükseltme | Kabul | ADR-007 |
| S-14 | ORTA | Tedarik zinciri / derleme | Kabul; `cargo vet` ertelendi (iki kişilik özel proje için orantısız; cargo-deny + sabitleme yeterli görüldü) | §5 CI, §6, T001 |
| S-15 | ORTA | Reviewer'da Bash | Kısmen: worktree + temizlik kontrolü kabul; izin listesi yerine kullanıcı onaylı kısıtlayıcı kanca | §8 |
| S-16 | DÜŞÜK | Sürüm / downgrade | Kabul | §3.3 |
| S-17 | DÜŞÜK | STUN/UPnP; sıfır çıkış T004'ten itibaren | Kabul | ADR-002, ADR-008 |
| S-18 | DÜŞÜK | Tek-örnek IPC | Kabul | §6 |
| S-19 | DÜŞÜK | SAS tarifi | Kabul | §3.4 |
| S-20 | ORTA | Test kapsamı | Kabul | §5 |

### P3 Yeniden denetim 1 (Explore ajanı, Opus) — Revizyon 2 üzerinde
Sonuç: 13 YÜKSEK+ bulgudan 7'si KAPALI (F01, F05, F06, F10, S-01, S-02, S-03), 6'sı KISMİ (F02, F03, F04, F07, F08, F09) ve **3 yeni YÜKSEK** (N1–N3) bulundu. Hiçbir şey ölçülmüş gibi sunulmamış; tüm görevler PLANNED.

| ID | Önem | Bulgu | Fable kararı ve düzeltme |
|---|---|---|---|
| F02 kalan | KRİTİK | S1'in geçme ölçütü ve başarısızlık planı yok; çapraz bağlantı kuralı yalnızca yeniden bağlantıda | Kabul → ADR-002: ölçüt, 3 basamaklı başarısızlık sırası, kural tüm akışlara genişletildi |
| F03 kalan / N3 | YÜKSEK | "Küçük anahtar arar" kuralı, karşı tarafın adresi değişince kimsenin aramamasına yol açıyor; toplam pencere yok | Kabul → iki taraf da eşzamanlı arar, çapraz bağlantı tekilleştirilir; 60 s pencere |
| F04 kalan | YÜKSEK | "Gerekirse" ölçülebilir değil | Kabul → ADR-001 karar kuralı (%1 eşik) |
| F07 kalan / N1 | YÜKSEK | `pipeline.rs`'e üç paralel görev yazmak zorunda | Kabul → `sv-core` genişleme noktaları + entegratör sırası; `lib.rs`/crate `Cargo.toml` T001'de |
| N2 | YÜKSEK | DPAPI deposunun T011'den önce sahibi yok | Kabul → `sv-secrets` crate'i, sahibi T004 |
| F08 kalan | YÜKSEK | M1 çift CGNAT'ta geçemez | Kabul → ağ kontrolü T007 için engelleyici; overlay'li M1 yolu tanımlandı |
| F09 kalan | YÜKSEK | Öznel ifadeler, AI seçim kuralı, M1 satırları | Kabul → §5 ve §4 M1 kapısı |
| N4 | ORTA | T010'un yetki alanı dar | Kabul → T010 tüm `sv-net` + `session.rs` |
| N5 | ORTA | Gecikme kapısı tahminden sıkı | Kabul → geçme ≤140 ms, esnek hedef ≤100 ms; toplam 73–142 olarak düzeltildi |
| N6, küçükler | DÜŞÜK | SAS etiketi, ALPN testi, TLS 1.2 hatası, "eşi unut" etkin görüşme, eşleşmiş akışta Auth yok | Kabul → §3.4, §5, ADR-008 |

### P4 Yeniden denetim 2 (Explore ajanı, Opus) — Revizyon 3 üzerinde
Sonuç: önceki 9 kalemin **tümü KAPALI**. Revizyonun getirdiği yeni bulgular:

| ID | Önem | Bulgu | Fable kararı ve düzeltme |
|---|---|---|---|
| N7 | YÜKSEK | İki yönlü davette çapraz bağlantı + "ilk kullanımda biter" → Auth kapanan bacakta başarılı olursa eşleşme rastgele kırılır | Kabul → §3.4: davet ilk Auth'ta katılımcı anahtarına bağlanır, aynı anahtardan ikinci Auth kabul; ses tekilleştirmeden sonra başlar; S1 ölçütüne eklendi |
| N8 | ORTA | Role göre TLS kuralları eksik; yanıt kodu içeriği tanımsız | Kabul → ADR-002 yanıt kodu, §3.4 iki rolde sabitleme |
| N9 | ORTA | Paralel görevler sahip olmadıkları dosyalara bağımlı | Kabul → `controller.rs`, olay/komut tipleri, rapor tesisatı T004'te |
| N10 | ORTA | T009/T008'in ihtiyaç duyduğu alanlar | Kabul → `RxStage`; T009 yetki alanı genişledi |
| N11 | ORTA | S1 yanlış başarısızlık verebilir | Kabul → NAT ölçütü yalnızca doğrulanmış NAT çiftinde bağlayıcı |
| — | DÜŞÜK | S1 satırı ifadesi; 140 ms geçme sınırı en kötü tahminin 2 ms altında | İfade düzeltildi; sınır medyan olduğu için korundu |

**Durum:** N7–N11 düzeltmeleri bu revizyona işlendi ancak **üçüncü bir bağımsız turla yeniden denetlenmedi** (kör döngüden kaçınmak için üç denetim turunda duruldu). Belge yazımı sırasında `docs/REVIEW.md`'ye "N7–N11 kapanışı T000/S1 ve T004 incelemesinde doğrulanacak" maddesi açık kalem olarak girer; S1'in geçme ölçütü N7'yi doğrudan sınar.
