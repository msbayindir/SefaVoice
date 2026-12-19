# T020 — README için gerçek ekran görüntüleri

**Kullanıcı isteği (2026-12-19):** "readmeyi düzenle arayüzün fotosunu vs ekle … bakan kişi indirip kurduğunda neyi göreceğini bilsin."

## Karar (entegratör)
- Çizim/maket yok; görüntüler gerçek uygulamanın penceresinden alınır.
- Ayrı iş akışı `.github/workflows/screenshots.yml` + `packaging/screenshots/capture.ps1` (adım 1, `e6995c1`): Windows koşucusunda uygulamayı atılacak bir profille Türkçe ve İngilizce açar, yalnız uygulama penceresini yakalar.
- **Engel:** barındırılan koşucuda OpenGL 2.0 yok; Windows derlemesi her zaman `glow` kullandığı için pencere açılmıyor (`spikes/s3-gui-tray/RESULT.md`). **Adım 2:** Windows'ta `SEFAVOICE_RENDERER=wgpu` ortam değişkeni verilirse `wgpu` kullanılır. Varsayılan (`glow`) ve değişken yokken davranış **değişmez**; kullanıcıya gösterilen bir ayar değildir.

## Yetkili dosyalar (adım 2)
`crates/sv-app/src/vm/caps.rs` (+ testleri), gerekiyorsa `crates/sv-app/src/main.rs` (yalnız çizici seçimi), `.github/workflows/screenshots.yml` (değişkeni betiğe geçirmek). Cargo dosyaları, `ci.yml` ve başka uygulama kodu değişmez.

## Adım 3 (2026-12-19)
İlk gerçek görüntülerde (koşu 50525818722) Görüşme sekmesi ve sihirbaz adımlarında içeriğin altı siyah çıktı: düz `Frame` yalnız içeriğinin arkasını boyuyor, kalan alan eframe'in koyu temizleme rengini gösteriyordu (T006'dan beri; her iki çizicide ve platformda aynı kod). Düzeltme: `CentralPanel` (aynı çerçeve). Yetkili dosyalar: `crates/sv-app/src/ui.rs`, `packaging/screenshots/capture.ps1` (Ayarlar'ı sayfa sayfa kaydırma). Düzeltmenin gerçek ekrandaki sonucu bir sonraki görüntü koşusunda ve kullanıcının cihazlarında doğrulanır.

## Kabul kriterleri
- Değişken yokken ya da başka bir değerdeyken Windows `glow` seçer (test); `wgpu` (büyük/küçük harf, boşluk fark etmez) verilince `wgpu` seçer (test); macOS davranışı aynı kalır (test).
- Gizlilik: görüntülerde davet/yanıt/adres kodu, IP adresi, kullanıcı ya da cihaz adı yok; entegratör her görüntüye bakmadan depoya koymaz.

## Rapor formatı
Durum · değişen dosyalar · komutlar ve gerçek çıktı · kabul kriterleri · DOĞRULANMADI · sapmalar · riskler.
