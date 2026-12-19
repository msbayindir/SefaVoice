# ADR-011 — macOS (Apple Silicon) deneme sürümü

**Durum:** Kabul edildi — kullanıcı kararı 2026-12-14. **Kapsam:** yalnız `main-mac-trial` dalı; `main`'e alınması ayrı kullanıcı kararı.

## Bağlam
Kullanıcının uzun süre Windows erişimi yok; kendisi M1 Mac'te, kardeşi Windows'ta. Uygulamanın hiçbir parçası gerçek cihazda denenmedi. Mac'te çalışan bir deneme sürümü, iki ev arası gerçek görüşmeyi (M1 kilometre taşı), gerçek mikrofonla sesi ve uyarlamalı ağı Windows beklenmeden sınamayı sağlar.

## Karar
- Birincil hedef **Windows x64 olarak kalır**. `aarch64-apple-darwin` yalnız **deneme** hedefidir: imzasız (ad-hoc), noter onaysız, tek kullanıcı için.
- **Gelenler:** ses (CoreAudio, `cpal` 0.18.2 — zaten sabitlenmiş), görüşme/eşleşme/SAS, ayarlar, istatistik, seviye çubuğu, mikrofon testi, davet kodu için pano.
- **Gelmeyenler (Mac'te kapalı, "bu sürümde yok"):** bas-konuş ve genel kısayollar (Girdi İzleme izni ister), sistem tepsisi/gizleme, Windows ile başlat, tek örnek denetimi, güç/ağ değişimi bildirimleri.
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

## Ek karar — 2026-12-14: işlem hattı iş parçacıklarına öncelik

İlk karar "MMCSS karşılığı yok" diyordu. 2. incelemede macOS CI'da ses yolu kirli çıktı (T015-Y1: uyku süreleri 100 ms'yi aşıyor, çalma kesintisi ≈%35). Karar değişti: **yalnız iki işlem hattı iş parçacığı** (gönderim/alım) macOS'ta yüksek QoS ve zaman kısıtlı zamanlama ister; süreç ve arayüz önceliği normal kalır (CLAUDE.md "yalnız ses/işlem hattı iş parçacıkları" kuralıyla aynı). İstek başarısız olursa görüşme sürer, durum ölçümlere yazılır. Gerçek M1'de etkisi **DOĞRULANMADI**.

Aynı gün: en düşük macOS sürümü **14.2** (ikili, 14.2'de gelen bir CoreAudio işlevine zorunlu bağlı; T015-O5).

## Ek (2026-12-19) — bas-konuş Mac denemesine giriyor (T018)
Kullanıcının yol haritası kararıyla (2026-12-14) bas-konuş ve kısayol tuşları "gelmeyenler" listesinden çıkar; [T018](../tasks/T018-macos-bas-konus.md) ile gelir. Yöntem: yalnız dinleyen `CGEventTap` (Girdi İzleme izni; yeni paket yok). İmzasız sürümde iznin her yeni derlemede yeniden verilmesi gerekebilir (DOĞRULANMADI). Tepsi, oturum açılınca başlatma, tek örnek denetimi ve güç/ağ bildirimleri hâlâ yok. Bu ek, T018 kabul edilene kadar bir plandır; o zamana kadar yukarıdaki liste geçerlidir.
