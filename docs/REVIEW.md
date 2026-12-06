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

## T000 — spike incelemesi (2026-12-07)
İki bağımsız `sv-reviewer` koşusu (yazarlardan ayrı ajanlar; kod değiştirmediler). Yerelde SAC yüzünden cargo çalıştırılamadı; doğrulama CI logları ve artifact'ları, dal diff'leri ve crate kaynakları üzerinden yapıldı. `cargo deny`/`cargo audit` spike'larda **koşmadı**.

**Hüküm: KRİTİK 0, YÜKSEK 0.** Yetkili dosya dışına çıkılmadı; dış ağ isteği, sır/anahtar/IP sızıntısı yok; action SHA'ları gerçek; runner sayıları PC-A sayısı gibi sunulmamış.

| ID | Önem | Bulgu | Fable kararı | Durum |
|---|---|---|---|---|
| T000-O1 (dsp) | ORTA | S4/S5 `cargo fmt --check`'ten geçmiyor; workflow'da fmt/clippy yok | Düzeltme implementer'a atandı | Düzeltme bekleniyor |
| T000-O2 (win) | ORTA | S3/S6 RESULT.md ortam CPU kaydı koşuya göre yanlış | Düzeltildi (`d337b42`) | Kapalı (yeniden incelenmedi; yalnız belge) |
| T000-O3 (dsp) | ORTA | DFN3 "30 ms" tanımı: hop hariç; hop dahil 40 ms | ADR-005 Ek A'ya işlendi; RESULT düzeltmesi atandı | ADR kapalı; RESULT bekleniyor |
| T000-O1 (net) | ORTA | Çapraz bağlantı tekilleştirmesi: yedek yol / aynı yönde çoklu bacakta iki taraf farklı bacağı kapatabilir; loopback'te hiç tetiklenmedi | **Tasarım değişikliği:** ADR-002 Ek A (exporter türevli bacak kimliği + `KeepLeg`); T004/T010'a zorunlu bozmalı test | Tasarım yazıldı, **bağımsız doğrulanmadı** → T004 incelemesinde |
| T000-O2 (net) | ORTA | "Sabitli SPKI + başka anahtarla imza" negatif testi yok (kod incelemesinde doğru) | T004'te zorunlu test (ADR-001 Ek A) | T004'e ertelendi — gerekçe: spike atılabilir kod; ürün doğrulayıcısı T004'te yeniden yazılır |
| T000-O3 (net) | ORTA | S2 kararının kanıtı yalnız runner/loopback; quinn zamanlayıcı etkisi ayrıştırılmadı; taban takılmayı çözmüyor | Karar korunur (özel denetleyici), sınırlar ADR-001 Ek A'da; T007'de gerçek ağda yeniden ölçüm | Ertelendi (T007) |
| DÜŞÜK'ler | DÜŞÜK | dsp D1–D8, win D2/D6/D7, net D1–D7 | RESULT.md düzeltmeleri atandı; ürüne dair olanlar ADR eklerine taşındı (MMCSS `!Send`, callback'te kilit yok, sınırsız kanal yok, Auth zaman aşımı, PKCS#8 sıfırlama → T002/T004 checklist) | win+net kapalı; dsp bekleniyor |

**Ölçülemeyenler (başarı sayılmaz):** S6'nın tamamı (ses cihazı yok); S3 karar kuralı (gerçek GPU/tray tıklaması yok); S1 gerçek LAN ve iki-NAT; tüm PC-A/PC-B süre ölçümleri. Neden: PC-A'da Smart App Control, tek PC. Bkz. ADR-009 Ek A.

### Açık kalemlerin güncel durumu
- **N7 (YÜKSEK → "S1 kanıtı var, T004'te kapanır"):** loopback'te doğrulandı (ilk Auth bağlar, aynı anahtar kabul, başka anahtar ret, bacak yarışında `binds == 1`). Açık: gerçek ağ, çoklu bacak (T000-O1 net), "ses tekilleştirmeden sonra başlar", T004 incelemesi. T004 kabulünü engeller, T001'i engellemez.
- **N8 (ORTA):** iki rolde sabitleme ve yalnız tek yönlü host'ta bilinmeyen anahtar kabulü çalışma zamanında doğrulandı; yanıt kodu içeriği uygulanmadı → T004/T010.
- **N9, N10 (ORTA):** değişmedi → T005/T008/T009 incelemesinde.
- **N11 (ORTA):** S1 kapsamında **kapalı** (NAT ölçütü "ÇALIŞTIRILAMADI" olarak raporlandı, yanlış başarısızlık üretmedi; elle koşu talimatı önkoşulu taşıyor).
