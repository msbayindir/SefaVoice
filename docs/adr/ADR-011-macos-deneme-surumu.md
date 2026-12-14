# ADR-011 — macOS (Apple Silicon) deneme sürümü

**Durum:** Kabul edildi — kullanıcı kararı 2026-12-14. **Kapsam:** yalnız `main-mac-trial` dalı; `main`'e alınması ayrı kullanıcı kararı.

## Bağlam
Kullanıcının uzun süre Windows erişimi yok; kendisi M1 Mac'te, kardeşi Windows'ta. Uygulamanın hiçbir parçası gerçek cihazda denenmedi. Mac'te çalışan bir deneme sürümü, iki ev arası gerçek görüşmeyi (M1 kilometre taşı), gerçek mikrofonla sesi ve uyarlamalı ağı Windows beklenmeden sınamayı sağlar.

## Karar
- Birincil hedef **Windows x64 olarak kalır**. `aarch64-apple-darwin` yalnız **deneme** hedefidir: imzasız (ad-hoc), noter onaysız, tek kullanıcı için.
- **Gelenler:** ses (CoreAudio, `cpal` 0.18.2 — zaten sabitlenmiş), görüşme/eşleşme/SAS, ayarlar, istatistik, seviye çubuğu, mikrofon testi, davet kodu için pano.
- **Gelmeyenler (Mac'te kapalı, "bu sürümde yok"):** bas-konuş ve genel kısayollar (Girdi İzleme izni ister), sistem tepsisi/gizleme, Windows ile başlat, tek örnek denetimi, güç/ağ değişimi bildirimleri, ses iş parçacıkları için MMCSS karşılığı.
- **Ses:** cihazın **kendi** örnekleme hızı ve kanal sayısı kullanılır (cihaz hızı değiştirilmez — başka uygulamaları etkiler ve cpal 0.18.2'de hız değiştirme hataları var); 48 kHz'e dönüşüm motordaki mevcut `rubato` yeniden örnekleyicisiyle.
- **Sırlar:** macOS Anahtar Zinciri (oturum anahtar zinciri, `security-framework`; yeni bağımlılık — entegratör onayı verildi, lisans MIT OR Apache-2.0). Düz dosyaya yedek **yazılmaz** (ADR-008'i zayıflatır; gerekirse ayrı kullanıcı kararı).
- **Veri yeri:** `~/Library/Application Support/SefaVoice`.
- **Arayüz:** eframe `wgpu` (Metal); `SEFAVOICE_RENDERER=glow` ile yedek.
- **Paket:** `SefaVoice.app` (Info.plist: `NSMicrophoneUsageDescription`, `NSLocalNetworkUsageDescription`), montajdan sonra ad-hoc `codesign`, `tar.gz` olarak CI artifact'i (yürütme biti korunsun diye).

## Sonuçlar
- Her yeni derlemede mikrofon, Anahtar Zinciri, yerel ağ ve güvenlik duvarı izinleri **yeniden sorulabilir** (ad-hoc imza kararlı kimlik vermez).
- İndirilen uygulamayı açmak için macOS 15+'ta Sistem Ayarları → Gizlilik ve Güvenlik → "Yine de Aç" (ya da karantina özniteliğini silmek) gerekir; adımlar kullanıcının sürümünde **DOĞRULANMADI**.
- Bulutta ve CI'da gerçek ses denenemez (CI'da ses aygıtı güvenilir değil, mikrofon izni yok): ilk gerçek deneme kullanıcıdadır.
- Mac denemesi Windows'un ses katmanını (WASAPI), bas-konuşu, oyun etkisini ve Windows paketini **doğrulamaz**.
- Kaynak: [RESEARCH](../RESEARCH.md) "macOS deneme sürümü araştırması" (2026-12-14).
