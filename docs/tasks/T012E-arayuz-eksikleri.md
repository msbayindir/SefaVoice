# T012-E — Arayüzde motor karşılığı olmayan özellikler

**Durum:** ACCEPTED (kısmi) — 2026-12-13 (REVIEW.md "T012-E"; küçük düzeltme turu ve elle testler açık)

## Amaç
T012'de "henüz yok" diye kapalı bırakılan, kullanıcının ilk kurulumda gerçekten ihtiyaç duyacağı özellikleri motor sözleşmeleriyle birlikte eklemek. Uydurma gösterge yok: her değer motordan ölçülür.

## Kapsam (öncelik sırasıyla)
1. **Mikrofon seviye çubuğu ve konuşma göstergesi** (kendi sesim; mümkünse karşı taraf): boru hattından kilitsiz (atomik) tepe/RMS ve "konuşuyor" bayrağı; ses yolunda ayırma/kilit/log yok; arayüz yalnız görünürken ve görüşme/test sırasında okur.
2. **Mikrofon testi (ağ olmadan):** seçili mikrofonu açıp seviye gösterme ve kısa "kendini duy" geri dinletme (yerel döngü, kayıt yok, diske yazılmaz, en çok ~10 s, kullanıcı başlatır/durdurur); ham/işlenmiş A/B yalnız mevcut gürültü azaltma kipleriyle.
3. **`NsFallback` uyarısı:** gürültü azaltma süre aşımıyla hafif kipe düşerse görünür uyarı.
4. **Windows ile başlat:** yalnız kullanıcı açarsa; `HKCU\...\Run` (yönetici gerekmez), kapatınca kayıt silinir; varsayılan kapalı. Sistem ayarı değişikliği olduğu için yalnız kullanıcının arayüzdeki açık eylemiyle yazılır.

## Kapsam dışı
Çalışırken cihaz/port değiştirme; `ConfirmSas { epoch }`; yapay zekâlı bastırma, yankı önleme (T008-B); T009 ayarları.

## Yetkili dosyalar
`sv-app/src/{app.rs,ui.rs,vm/*,platform.rs}`; `sv-engine/src/session.rs` (yalnız eklemeli gözlem/komut), `sv-engine` içinde yeni modül(ler) ve testler; `sv-platform` içinde yeni `autostart` modülü. **Entegratör sırası (ön onaylı, dar ve eklemeli):** `sv-core` uzatma noktasına seviye/konuşma ölçümü için eklemeli alan; `pipeline.rs`'e yalnız ölçümün yayımlandığı tek nokta (gerekirse — önce mevcut uzatma noktalarıyla dene); `sv-platform/Cargo.toml` ve `lib.rs`'e `windows` kasasının `Win32_System_Registry` özelliği ve modül satırı — **`Cargo.lock` bayt düzeyinde aynı kalmalı**; kalmıyorsa dur ve bildir. Yeni kasa bağımlılığı yok.

## Kurallar
CLAUDE.md'nin tümü; özellikle gerçek zamanlı ses kuralları (ölçüm yayımı: kare başına birkaç atomik yazma, başka hiçbir şey), ses kaydı yok, sırlar/cihaz kimlikleri loglanmaz, arayüz gizliyken çizmez.

## Kabul kriterleri
- [ ] Seviye/konuşma göstergesi gerçek ölçümden; ölçüm yokken gösterilmez (sahte/sabit değer yok); ses yolu testleri (`assert_no_alloc`, süre histogramı) bozulmadı.
- [ ] Mikrofon testi ağ olmadan çalışır; hiçbir şey diske yazılmaz; görüşme sırasında başlatılamaz.
- [ ] `NsFallback` uyarısı test edildi.
- [ ] Windows ile başlat: varsayılan kapalı; aç/kapat kayıt defterinde doğru (Windows CI testi, HKCU, test sonunda temizlenir); yükseltme gerekmez.
- [ ] Kapılar yeşil; Windows CI yeşil.

## Elle test (T012-GC'ye eklenir)
Gerçek mikrofonla seviye çubuğu ve geri dinletme; Bluetooth kulaklıkta davranış; Windows ile başlat'ın yeniden açılışta çalışması; oyun sırasında çubuğun CPU etkisi.

## Rapor formatı
[README](README.md).
