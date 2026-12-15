# T016 — Bağlanma kolaylığı

**Durum:** T016-A IN_PROGRESS (2026-12-14). T016-B PLANNED — kullanıcı kararları alındı (2026-12-14); T016-A birleşince başlar.

## Amaç
İlk gerçek görüşmede (2026-12-14) görülen üç sorun: (1) katılan tarafta STUN kapalıyken yanıt kodu yalnız ev içi adres taşıdı, kimse uyarılmadı; (2) STUN seçimi saklanmıyor; (3) eşleşmiş kardeşi davetsiz arama iki tarafın da basmasını istiyor, anlaşılmadı. Kullanıcı kararı (2026-12-14): STUN onayı bir kez verilince hatırlansın, kapalıyken uygulama uyarsın, eşleşmiş kardeş tek tuşla aranabilsin.

Tasarım kaynağı: salt okunur tasarım raporu (2026-12-14); özeti bu dosyada. İlgili ADR: [002](../adr/ADR-002-baglanti-ve-davet.md), [008](../adr/ADR-008-guvenlik-ve-kimlik.md); [SECURITY](../SECURITY.md).

## T016-A — onayı hatırla, uyar, adresleri taze tut (şimdi)
1. **Kalıcı STUN onayı.** `settings.toml` → `network.stun_enabled` (alan zaten var, kullanılmıyor) + yeni `network.stun_server` (uzunluk sınırlı, `StunConfig` doğrulamasından geçer; onay hangi sunucu için verildiyse onunla saklanır). Varsayılan **kapalı**; sürüm numarası değişmez. Kutuyu kaldırmak: kaydı kapatır, motoru kapatır, bekleyen STUN sorgusunu iptal eder. Açılışta ayardan okunur; **açılışta sorgu yapılmaz** (yalnız oda açarken, katılırken ve — yeni — eşleşmiş kardeşi ararken).
2. **Uyarılar (yalnız yerel bilgi; protokol değişmez).**
   - Kodumda dış adres yok ve STUN kapalı → "Kodunuzda yalnız ev içi adres var; ayrı evlerde çalışmaz…".
   - STUN açık ama yanıt gelmedi (bugün hata yutuluyor) → "Dış adres bulunamadı…".
   - Karşı tarafın davet/yanıt kodunda yalnız özel/bağlantı-yerel adres var → "Karşı tarafın kodunda dış adres yok…" (çıplak "ulaşılamadı" yerine).
   - Sabit port (47820) alınamayıp geçici porta düşüldü → uyarı.
   - STUN'un gördüğü port ≠ yerel port → yalnız Tanılama'da bilgi.
3. **Adres tazeliği.** STUN ile bulunan dış adres görüşme içi aday güncellemesine eklenir; karşıdan öğrenilen adresler kalıcı kayda yazılır (önce dış adresler, en çok 4, yansıma süzgeci korunur); `CallPairedPeer` de (onay varsa) STUN sorar. Böylece her başarılı görüşme iki tarafın kaydını yeniler.

**Kurallar:** STUN varsayılan kapalı ve yalnız açık onayla; onaysız hiçbir dış istek yok (test: onay kapalıyken ham datagram sayısı 0). IP, davet, anahtar hiçbir düzeyde loglanmaz (kanarya testi). Ağdan gelen her girdi sınır denetiminden geçer. Ses yolu değişmez. Arayüz metinleri sade Türkçe; arayüzün genel düzeni T017'de yeniden yapılacak, burada yalnız gereken metin/kutu değişir.

**Yetkili dosyalar:** `crates/sv-core/src/settings.rs` (entegratör onayı: yalnız `stun_server` alanı ve yorum), `crates/sv-engine/src/session.rs` + `tests/session_fsm.rs`, `tests/session_quic.rs`, `crates/sv-net/src/transport.rs`, `crates/sv-net/src/discovery/stun.rs`, `crates/sv-app/src/{app.rs,ui.rs,vm/settings.rs,vm/connection.rs,vm/warnings.rs}`, `crates/sv-platform/src/settings_store.rs` (testler), gerekiyorsa `crates/sv-secrets/src/store.rs` (yalnız mevcut 4 adres yuvasının yazımı). Yeni bağımlılık yok. Yeni `127.0.0.N` adresi gerekiyorsa `ci.yml` macOS `lo0` listesine eklenir (rapor et).

**Kabul kriterleri:** onay saklanır/geri alınır (gidiş-dönüş testi); onay kapalıyken dış istek 0; dört uyarı için birim/oturum testi; öğrenilen adreslerin kalıcılığı ve sınıf süzgeci testi; `CallPairedPeer` STUN yolu testi; Windows/macOS/Linux kapıları yeşil; log kanaryası.

## T016-B — tek tuşla arama ("hazır bekle" + çalma) (kullanıcı kararından sonra)
Bugün eşleşmiş arama iki tarafın da basmasını ister: uygulama boştayken dinlemez; NAT arkasında aranan tarafın modemi, ancak o da dışarı paket gönderiyorsa içeri alır. Önerilen tasarım: uygulama açık ve eşleşmişken **hazır bekleme** — yalnız eşleşmiş anahtarı kabul eden dinleme + kayıtlı dış adrese 20 sn'de bir 20 baytlık yoklama paketi (yanıtsız; yükseltme vektörü değil; ≈9 kB/saat/adres) → tek taraf arayınca karşıda **çalar**, kabul edilmeden ses başlamaz. Adres değişirse ve karşı NAT kısıtlıysa sunucusuz hiçbir yol yetmez → kısa "adres kodu" ile yenileme. Protokol: `Ringing` durumu, `CallAccepted` iletisi, `RING` yeteneği (eski sürümle uyumlu).

**Kullanıcı kararları (2026-12-14):** hazır bekleme **yapılsın** (ayrı açma/kapama düğmesi, varsayılan kapalı; açıkken uygulama açık olduğu sürece yalnız eşleşmiş anahtarı dinler, 20 sn'de bir küçük yoklama paketi gönderir ve STUN'a açılışta + ağ değişiminde de sorar — kullanıcıya böyle anlatıldı ve kabul etti); gelen arama bildirimi **pencere/tepsi + sistem bip sesi** (ses yoluna dokunulmaz); **otomatik kabul yok** (seçenek olarak da şimdilik eklenmez; her arama elle kabul edilir). Entegratör kararı: 14 gün temassız adrese yoklama bırakılır.

**Önceki soru listesi (kayıt için):** (1) hazır bekleme ayrı bir onay mı; (2) uygulama açıkken sürekli dinleme + 20 sn'de bir küçük paket; (3) STUN'un açılışta ve ağ değişiminde de sorulması; (4) çalma bildirimi biçimi; (5) otomatik kabul seçeneği; (6) 14 gün temassız adrese yoklamayı bırakma. **DOĞRULANMADI:** modemlerin UDP zaman aşımları ve port koruması (yalnız iki gerçek ağda görülür); quinn'in 20 baytlık yoklamayı sessizce attığı.

## T016-C — adres kodu + bip sesi (T016-B incelemesinden sonra)
T016-B'de yapılmayan iki parça: (1) **adres kodu** — eşleşmiş arama hiçbir kayıtlı adrese ulaşamazsa bir taraf yalnız güncel adreslerini içeren kısa bir kod üretir, diğeri yapıştırır; kod kimlik doğrulamaz (kararı sabitlenmiş anahtar verir), en çok 2 ek arama hedefi ekler, el sıkışması kanıtlayana kadar saklanmaz ve yoklanmaz; (2) **gelen aramada sistem bip sesi** (kullanıcı kararı) — Windows `MessageBeep`, macOS `NSBeep`; yalnız mevcut crate'lere özellik bayrağı (entegratör onayı: `windows` → `Win32_System_Diagnostics_Debug`, `objc2-app-kit` → `NSGraphics`), yeni crate yok, ses hattına dokunulmaz.

**T016-C eki (2026-12-15, entegratör):** "en çok 2 ek arama hedefi" şöyle uygulanır ve kabul edilmiştir: yapıştırılan koddan en çok **2 genel + 2 diğer (ev içi)** adres, en çok 4 tur (yapıştırma başına en çok 16 bağlantı denemesi), yalnız bir sonraki eşleşmiş aramada ve 10 dakika içinde. Yetkili dosyalar: `sv-platform/src/alert.rs` (yeni) + `lib.rs` dışa aktarımı, `sv-platform/Cargo.toml` ve kök `Cargo.toml` (yalnız `Win32_System_Diagnostics_Debug` / `NSGraphics` özellik bayrakları), `sv-core/src/engine.rs` (`Ringing{incoming:true} → Listening` geçişi, `CreateAddressCode` / `UseAddressCode` komutları), `sv-net/src/invite.rs`, `sv-engine/src/session.rs` + testleri, `sv-app/src/{app.rs, ui.rs, vm/*}`, `fuzz/fuzz_targets/response_code.rs` + tohumları.

## Elle test (kullanıcı — T016-GC)
Hazır bekleme için: ikiniz de "Hazır bekle"yi açın → bir taraf "Ara"ya basınca diğerinde çalıyor mu; "Kabul et"e basmadan ses geliyor mu (gelmemeli); "Reddet" ve "Vazgeç" doğru mesajı gösteriyor mu; 10 dakikadan uzun boşta bekledikten sonra arama yine ulaşıyor mu; hazır bekleme kapalıyken tek taraflı arama bağlanmamalı. Bip sesi için: arama gelince sistem uyarı sesi hemen ve sonra 3 saniyede bir çalıyor mu — pencere açıkken, simge durumundayken ve tepsideyken ayrı ayrı; kabul/ret/vazgeçme/zaman aşımında hemen susuyor mu; ses kulaklıktaki görüşme sesine karışıyor mu. Adres kodu için: bir tarafın modemi yeniden başlatıldıktan sonra arama ulaşmıyorsa "Adres kodu oluştur" → karşıya gönder → o yapıştırıp "Ara"ya bassın; bağlanıyor mu, sonraki aramalar kodsuz çalışıyor mu.

## Elle test (kullanıcı — T016-GC)
İki evde: STUN onayı bir kez verilip uygulama kapatılıp açılınca hatırlanıyor mu; STUN kapalıyken uyarılar çıkıyor mu; görüşmeden sonra davetsiz arama (ikiniz de basarak) çalışıyor mu; modem yeniden başlatıldıktan sonra ne oluyor.

## Rapor formatı
[README](README.md).
