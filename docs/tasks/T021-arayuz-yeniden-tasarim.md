# T021 — Arayüzü baştan tasarlama (görsel yenileme)

**Kullanıcı isteği (2026-12-20):** "arayüz hiç hoş durmuyor, baştan savma olmuş; Claude Design kullanarak baştan tasarla … sonra README'yi güncelle … sonunda main'e birleştir."

## Amaç
T017'nin akışı (iki sekme, sihirbaz, durum başına tek ekran) ve tüm davranış **aynı kalır**; değişen yalnız görünüştür. **Kullanıcı ilk (koyu, kartlı) tasarımı reddetti; 2026-12-20'de Apple tarzı ikinci tasarımı onayladı ("Tasarımı onayla").** Tasarım kaynağı: entegratörün tasarım tuvali; depodaki başvuru görüntüleri `docs/assets/design/t021-1-…png` (eşleşme, sihirbaz, hazır), `t021-2-…png` (gelen arama, görüşme, Ayarlar), `t021-3-koyu.png` (koyu görünüm) ve kesin renk/ölçü değerleri için `docs/assets/design/t021-tasarim-kaynagi.py` (HTML üreten betik — **yalnız başvuru**, uygulamaya girmez; `LIGHT` ve `DARK` sözlükleri renklerin kaynağıdır).

## Tasarım kararları (entegratör; Apple Human Interface Guidelines'tan: cam yalnız denetim/gezinme katmanında, içerik sade gruplar, sistem yazı tipi, ≥ 44 dokunma hedefi)
- **Açık ve koyu görünüm; sistem ayarını izler** (egui/eframe'in sistem teması tercihi). Sistem teması okunamıyorsa açık. Kullanıcıya gösterilen yeni bir ayar yok.
- **Renkler:** `t021-tasarim-kaynagi.py` içindeki `LIGHT`/`DARK` (zemin `#F2F2F7`/`#000000`, grup `#FFFFFF`/`#1C1C1E`, metin `#1C1C1E`/`#F5F5F7`, ikincil `#636366`/`#A1A1A8`, ayırıcı `#E3E3E8`/`#2E2E33`, mavi `#0A66E0`/`#4C9BFF`, yeşil `#1B873A`/`#2FB65A`, kırmızı `#D92D2A`/`#FF5A52`).
- **"Cam" yalnız iki yerde:** üstte ortalanmış kapsül biçimli Görüşme/Ayarlar seçici ve görüşme ekranının altındaki yüzen düğme çubuğu (yuvarlak düğmeler). Gerçek arka plan bulanıklığı yoktur (egui'de hazır değil; pencere düzeyinde Mica/vibrancy bu görevin dışında): yarı saydam dolgu + ince açık kenarlık + yumuşak gölge, arkada pencerenin üst köşelerinde çok hafif mavi/yeşil renk geçişi (görüşme ekranında altta da) ile taklit edilir. Renk geçişi önceden hesaplanmış bir doku ya da köşe renkli ağ (mesh) ile, kare başına ayırma yapmadan çizilir.
- **İçerik:** iOS Ayarlar tarzı gruplar — köşe 16, satırlar arasında soldan girintili ince ayırıcı, satırda solda renkli yuvarlak-kare simge rozeti (32, köşe 8, beyaz çizgi simge), başlık 16 yarı kalın + 13 ikincil alt satır, sağda ok / anahtar / onay işareti. Grup altı açıklama metni 13 ikincil (grubun dışında, 16 girintili). Bölüm başlığı 13 yarı kalın ikincil.
- **Düğmeler:** birincil eylem dolu kapsül (yükseklik 50; "Ara" yeşil), satır içi küçük eylem gri kapsül (32) mavi yazı ("Tuş ata"), metin eylemleri mavi ("Cihazları listele"). Gelen arama ve görüşme: yuvarlak düğmeler (72 / 60) altında etiket; reddet/bitir kırmızı, kabul yeşil, diğerleri cam.
- **Anahtar:** iOS tarzı (50×30, açıkken yeşil). **Seçim:** ses kalitesi satırlarında seçili olanda mavi onay işareti. **Dil:** üç parçalı gri denetim. **Açılır seçim:** sağda değer + yukarı-aşağı ok.
- **Arama ekranları:** ortada gri geçişli daire içinde kişi simgesi (eşin adı yoktur → "Kardeşin" / "Your sibling"), altında durum; görüşmede süre (sabit genişlikli rakam), tek kelimelik bağlantı kalitesi (nokta + "Bağlantı iyi/orta/zayıf/ölçülüyor…"), mikrofon çubuğu, bas-konuş durumu satırı.
- **Ölçüler:** pencere 600×680 (en küçük boyut korunur), yatay kenar boşluğu 24, büyük başlık 28 kalın, gövde 15–16, ikincil 13; her tıklanabilir hedef ≥ 44 yüksek (satırlar dahil).
- **Yazı tipi:** paketlenen yeni dosya yok. Açılışta sistem yazı tipi yüklenir (Windows: Segoe UI + Semibold/Bold; macOS: sistem yazı tipi dosyası), bulunamazsa ya da okunamazsa egui varsayılanına sessizce düşülür. Yalnız sabit sistem yollarından, boyut sınırıyla (≤ 32 MiB), açılışta ve arayüz iş parçacığında okunur; ses yolunda değildir. Türkçe harfler görünmelidir. macOS yolu ve değişken yazı tipinin egui ile çalışması DOĞRULANMADI — düşüş yolu bu yüzden zorunlu.
- **Simgeler:** emoji ve simge yazı tipi yok; egui `Painter` ile çizilen çizgi simgeler (başvuru betiğindeki SVG yolları örnek alınır).
- **Alt satır:** kilit simgesi + "Sunucu yok · Hesap yok · Uçtan uca şifreli" (yeni metin, TR/EN).
- Başvuru görüntülerinde olmayan her durum (uyarı şeritleri, onay pencereleri, güvenlik duvarı notu, izin satırları, mikrofon testi, "henüz yok" satırları, Gelişmiş'in içi, kod gösterilen sihirbaz adımları — kod tek aralıklı bir grupta + "Kopyala"; dört kelime büyük etiketler; bağlanıyor/yeniden bağlanıyor; hata ekranları) aynı dilin parçalarıyla çizilir; hiçbir mevcut bilgi, uyarı, onay metni ya da denetim **kaldırılmaz ve gizlenmez**.
- Sürekli yeniden çizim gerektiren canlandırma yok; "gizliyken çizme" kuralı aynen korunur.

## Değişmeyenler (inceleme reddi nedeni)
- Davranış, durum makinesi, motor komutları, ayar şeması, kısayol/bas-konuş mantığı, gizlilik ve onay akışları; `vm/` içindeki karar mantığı.
- Mevcut metinlerin anlamı. Yeni metinler yalnız `vm/i18n.rs` tablosuna, TR ("sen") + EN, teknik sözcük olmadan eklenir; mevcut metin testleri geçmeye devam eder. Onay ve gizlilik metinleri (dış adres, hazır bekleme, izin) **kısaltılmaz**; uzun açıklamalar kart içinde ikincil metin ya da "Bu ne işe yarar?" katlı bölümünde kalabilir.
- Ölçülmemiş değer "—" olarak gösterilir. Kod/adres/anahtar hiçbir yeni yerde gösterilmez ya da log'a yazılmaz.

## Yetkili dosyalar
`crates/sv-app/src/ui.rs`; yeni `crates/sv-app/src/ui_theme.rs` ve `crates/sv-app/src/ui_kit.rs` (tema, yazı tipi yükleme, çizilen simgeler, ortak bileşenler — gerekiyorsa tek dosyada da olabilir); `crates/sv-app/src/main.rs` (yalnız modül satırları ve tema/yazı tipi kurulumu çağrısı); `crates/sv-app/src/app.rs` (yalnız çizimle ilgili küçük alanlar; davranış değişmez — her değişiklik raporlanır); `crates/sv-app/src/vm/look.rs` (renk/ölçü sabitleri ve saf yerleşim hesapları + testleri), `crates/sv-app/src/vm/i18n.rs` (yalnız yeni metinler + test listeleri); `packaging/screenshots/capture.ps1` (yalnız `$Layout` koordinatları ve yeni düzenin gerektirdiği tıklama noktaları; gizlilik kuralları aynı). Cargo dosyaları, `sv-core`, `sv-engine`, `sv-platform` ve başka kasalar değişmez; yeni bağımlılık yok.

## Kabul kriterleri
- Bütün kapılar (fmt, check, clippy Linux + Windows çapraz, test, release) geçer; `ui.rs` yalnız Windows/macOS'ta derlendiği için Windows çapraz clippy zorunludur, macOS için ne yapıldığı raporlanır.
- Saf kısımlar test edilir: iki temada renk karşıtlığı (gövde ve ikincil metin/zemin çiftleri ≥ 4,5:1; dolu düğme üstündeki beyaz yazı ve büyük başlık ≥ 3:1), tema seçimi kararı, ölçü sabitleri (dokunma hedefi ≥ 44), yazı tipi yolu seçimi ve düşüş kararı, yeni metinlerin TR/EN çifti ve "sen" kuralı.
- T017'deki her durumun bir ekranı vardır; kaldırılan denetim/metin yoktur (rapor: eski → yeni eşleme tablosu).
- Görüntü: ekran görüntüsü iş akışı yeni düzenle çalışır; entegratör görüntülere bakar. Gerçek cihazda görünüm kullanıcı tarafından doğrulanır (T021-GC).

## Elle test (T021-GC)
Windows ve Mac'te: yazı tipi düzgün mü (Türkçe harfler), bütün ekranlar okunuyor mu, pencere küçültülünce taşma var mı, görüşme ekranındaki üç düğme, Ayarlar'da kaydırma, uyarı şeritleri.

## Rapor formatı
Durum · değişen dosyalar · eski → yeni ekran/denetim eşlemesi · yeni metinler (TR | EN) · komutlar ve gerçek çıktı · kabul kriterleri · DOĞRULANMADI · sapmalar · riskler.
