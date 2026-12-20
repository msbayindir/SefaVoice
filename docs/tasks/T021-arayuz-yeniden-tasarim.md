# T021 — Arayüzü baştan tasarlama (görsel yenileme)

**Kullanıcı isteği (2026-12-20):** "arayüz hiç hoş durmuyor, baştan savma olmuş; Claude Design kullanarak baştan tasarla … sonra README'yi güncelle … sonunda main'e birleştir."

## Amaç
T017'nin akışı (iki sekme, sihirbaz, durum başına tek ekran) ve tüm davranış **aynı kalır**; değişen yalnız görünüştür: koyu tema, kart düzeni, büyük ve net düğmeler, çizilmiş simgeler, sistem yazı tipi. Tasarım kaynağı: entegratörün hazırladığı tasarım tuvali; depodaki başvuru görüntüleri `docs/assets/design/t021-1-…png`, `t021-2-…png` ve ölçüler/renkler için `docs/assets/design/t021-tasarim-kaynagi.py` (HTML üreten betik — **yalnız başvuru**, uygulamaya girmez).

## Tasarım kararları (entegratör)
- **Tek tema: koyu.** Renkler: zemin `#111318`, yüzey `#1A1D24`, yüzey-2 `#232730`, kenarlık `#2C313C`, metin `#ECEEF2`, ikincil metin `#A3ABBA`, vurgu (yeşil) `#34C77B` üstünde metin `#07140D`, seçili yeşil kart zemini `#17281F`, tehlike `#F0616D`, bağlantı mavisi `#7FB2FF`, uyarı kartı için kehribar (yazar seçer; metin karşıtlığı ≥ 4,5:1).
- **Ölçüler:** pencere 600×680 (değişmez, en küçük boyut korunur); kenar boşluğu 28; kart köşesi 14, düğme köşesi 12, giriş köşesi 10; düğme/dokunma hedefi yüksekliği ≥ 44; gövde yazısı 15, ikincil 13,5, başlık 26, bölüm etiketi 13 büyük harf.
- **Yazı tipi:** paketlenen yeni dosya yok. Açılışta sistem yazı tipi yüklenir (Windows: Segoe UI + Segoe UI Semibold; macOS: sistem yazı tipi dosyası), bulunamazsa ya da okunamazsa egui varsayılanına sessizce düşülür. Yalnız sabit sistem yollarından, boyut sınırıyla (≤ 32 MiB), açılışta ve arayüz iş parçacığında okunur; ses yolunda değildir. Türkçe harfler (ı İ ş ğ ç ö ü) görünmelidir. macOS yolu ve değişken yazı tipinin egui ile çalışması DOĞRULANMADI — düşüş yolu bu yüzden zorunlu.
- **Simgeler:** emoji ve simge yazı tipi yok; egui `Painter` ile çizilen basit çizgi simgeler (telefon, gönder, gelen kutusu, ev, dünya, mikrofon, kulaklık, kilit, çarpı, ok, klavye, dalga). Eşin "avatarı" harf değil, genel bir kişi/kulaklık simgesidir (eşin adı yoktur).
- **Üst şerit:** solda logo işareti + "SefaVoice", sağda iki parçalı sekme denetimi (Görüşme / Ayarlar). **Alt şerit:** kilit simgesi + "Sunucu yok · Hesap yok · Uçtan uca şifreli" (yeni metin, TR/EN).
- **Ekranlar (başvuru görüntülerindeki gibi):** eşleşme seçimi (iki seçim kartı + bağlantı), sihirbaz adımları (geri bağlantısı + başlık + seçim kartları; kod gösterilen adımlarda kod tek aralıklı bir kutuda ve "Kopyala" düğmesiyle; dört kelime büyük etiketler halinde), eşleşmiş/hazır (eş kartı + büyük "Ara" + "Hazır bekle" anahtarı + mikrofon çubuğu), gelen arama (ortada, "Reddet" / "Kabul et"), görüşme (süre, tek kelimelik bağlantı kalitesi rozeti, mikrofon çubuğu, üç büyük düğme: mikrofonu kapat, sesi kapat, görüşmeyi bitir; bas-konuş durumu satırı), Ayarlar (bölüm etiketleri + kartlar; ses kalitesi seçenekleri seçim kartı; anahtarlar; dil üç parçalı denetim; "Gelişmiş" katlı).
- Başvuru görüntülerinde olmayan her durum (uyarı şeritleri, onay pencereleri, güvenlik duvarı notu, izin satırları, mikrofon testi, "henüz yok" satırları, Gelişmiş'in içi, bağlanıyor/yeniden bağlanıyor, hata ekranları) aynı dilin parçalarıyla (kart, rozet, düğme türleri) çizilir; hiçbir mevcut bilgi, uyarı, onay metni ya da denetim **kaldırılmaz ve gizlenmez**.
- Sürekli yeniden çizim gerektiren canlandırma yok (çalan arama dahil); "gizliyken çizme" kuralı aynen korunur.

## Değişmeyenler (inceleme reddi nedeni)
- Davranış, durum makinesi, motor komutları, ayar şeması, kısayol/bas-konuş mantığı, gizlilik ve onay akışları; `vm/` içindeki karar mantığı.
- Mevcut metinlerin anlamı. Yeni metinler yalnız `vm/i18n.rs` tablosuna, TR ("sen") + EN, teknik sözcük olmadan eklenir; mevcut metin testleri geçmeye devam eder. Onay ve gizlilik metinleri (dış adres, hazır bekleme, izin) **kısaltılmaz**; uzun açıklamalar kart içinde ikincil metin ya da "Bu ne işe yarar?" katlı bölümünde kalabilir.
- Ölçülmemiş değer "—" olarak gösterilir. Kod/adres/anahtar hiçbir yeni yerde gösterilmez ya da log'a yazılmaz.

## Yetkili dosyalar
`crates/sv-app/src/ui.rs`; yeni `crates/sv-app/src/ui_theme.rs` ve `crates/sv-app/src/ui_kit.rs` (tema, yazı tipi yükleme, çizilen simgeler, ortak bileşenler — gerekiyorsa tek dosyada da olabilir); `crates/sv-app/src/main.rs` (yalnız modül satırları ve tema/yazı tipi kurulumu çağrısı); `crates/sv-app/src/app.rs` (yalnız çizimle ilgili küçük alanlar; davranış değişmez — her değişiklik raporlanır); `crates/sv-app/src/vm/look.rs` (renk/ölçü sabitleri ve saf yerleşim hesapları + testleri), `crates/sv-app/src/vm/i18n.rs` (yalnız yeni metinler + test listeleri); `packaging/screenshots/capture.ps1` (yalnız `$Layout` koordinatları ve yeni düzenin gerektirdiği tıklama noktaları; gizlilik kuralları aynı). Cargo dosyaları, `sv-core`, `sv-engine`, `sv-platform` ve başka kasalar değişmez; yeni bağımlılık yok.

## Kabul kriterleri
- Bütün kapılar (fmt, check, clippy Linux + Windows çapraz, test, release) geçer; `ui.rs` yalnız Windows/macOS'ta derlendiği için Windows çapraz clippy zorunludur, macOS için ne yapıldığı raporlanır.
- Saf kısımlar test edilir: renk karşıtlığı (metin/zemin çiftleri ≥ 4,5:1, büyük başlık ≥ 3:1), ölçü sabitleri (dokunma hedefi ≥ 44), yazı tipi yolu seçimi ve düşüş kararı, yeni metinlerin TR/EN çifti ve "sen" kuralı.
- T017'deki her durumun bir ekranı vardır; kaldırılan denetim/metin yoktur (rapor: eski → yeni eşleme tablosu).
- Görüntü: ekran görüntüsü iş akışı yeni düzenle çalışır; entegratör görüntülere bakar. Gerçek cihazda görünüm kullanıcı tarafından doğrulanır (T021-GC).

## Elle test (T021-GC)
Windows ve Mac'te: yazı tipi düzgün mü (Türkçe harfler), bütün ekranlar okunuyor mu, pencere küçültülünce taşma var mı, görüşme ekranındaki üç düğme, Ayarlar'da kaydırma, uyarı şeritleri.

## Rapor formatı
Durum · değişen dosyalar · eski → yeni ekran/denetim eşlemesi · yeni metinler (TR | EN) · komutlar ve gerçek çıktı · kabul kriterleri · DOĞRULANMADI · sapmalar · riskler.
