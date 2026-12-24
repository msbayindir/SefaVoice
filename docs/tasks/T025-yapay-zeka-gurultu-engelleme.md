# T025 — Yapay zekâ gürültü engelleme ("Yüksek" kademesi)

**Kullanıcı kararı (2026-12-24):** ilk gerçek oyun görüşmesinde (30 dk, iki tarafta `Güçlü`) fare/klavye tıkı ve koltuk gıcırtısı hâlâ duyuldu; kullanıcı yapay zekâ gürültü engelleme istedi. "Mükemmel olmasın, iyi olsun; dediklerim çözülsün." Kullanıcıdan kayıt alınmayacak. Tam süreç (ses yolu + olası yeni bağımlılık).

## Amaç
Konuşma **sırasında** araya giren kısa, ani sesleri (fare/klavye tıkı, gıcırtı) azaltan, isteğe bağlı üçüncü bir kademe. `Güçlü` yalnız kelimeler arasında keser; bu yöntemin sınırıdır.

## Tasarım sınırları (entegratör)
1. **Varsayılan değişmez** (`Hafif`). `Hafif` ve `Güçlü` kademelerinin davranışı, gecikmesi ve kodu değişmez. Yeni kademe yalnız seçilince çalışır.
2. Öncelik sırası geçerlidir: doğal ses → oyun pingi/FPS → düşük gecikme. Kademe ek gecikme getiriyorsa arayüzde açıkça yazılır (ms ile).
3. Gerçek zamanlı kurallar aynen geçerli: ses geri çağrısında ve TX sıcak yolunda ayırma/kilit/log/dosya-model yükleme yok. Bunu sağlayamayan motor yalıtılmış iş parçacığında, sınırlı SPSC kuyruklarla çalışır; yetişemezse **en eski ses düşer** ve kademe o an için `Hafif`e geri düşer (mevcut `fallback.rs` düzeni).
4. Model ağırlıkları derleme zamanında indirilmez; ağda hiçbir şey çalışma zamanında indirilmez. Kod ve ağırlık lisansı **ayrı ayrı** doğrulanır (izin listesi). Git bağımlılığı `rev` ile sabitlenir.
5. Telemetri ve ses kaydı yok. Ölçüm için üretilen ses dosyaları depoya girmez.
6. Windows x64 birincil hedef; macOS deneme sürümü bozulmaz.

## Aşamalar
### Aşama 0 — karşılaştırma (ürün kodu değişmez)
Aynı giriş üzerinde dört yol: `Hafif`, `Güçlü`, RNNoise (`nnnoiseless` 0.5.2; kilit dosyasında var, yalnız `eval-engines`), DeepFilterNet3 (`spikes/s5-dsp-ai`, tract; çalışma alanı dışında).
- **Giriş:** gerçek insan konuşması (açık lisanslı, kısa; depoya girmez, kaynağı ve lisansı raporda) + sentetik fare tıkı, klavye vuruşu, gıcırtı; hem konuşma aralarında hem konuşma **üstünde**. Sentetik "konuşma benzeri" sinyal sinir ağları için geçerli değildir (gürültü sayabilirler).
- **Ölçüm:** tık/gıcırtı artığı (dB, aralarda ve konuşma üstünde ayrı), konuşma bozulması (SI-SDR, HPF'li referans), algoritmik gecikme (beyan + ölçüm), blok süresi p50/p99/en çok, kararlı durumda ayırma sayısı, model/ikili boyutu.
- **Çıktı:** her yol için dinlenebilir WAV (48 kHz mono, karalama dizininde) — kullanıcı kulakla karar verecek; ölçüm tablosu; öneri.
- **Yetkili dosyalar:** `crates/sv-tools/src/bin/dsp_eval.rs`, `crates/sv-dsp/tests/common/synth.rs`, `spikes/s5-dsp-ai/**`. `Cargo.toml`/`Cargo.lock` (çalışma alanı) **değişmez**.

### Aşama 1 — ürüne ekleme
Aşama 0 sonucuna ve kullanıcının dinleme kararına göre entegratör ayrıca yazar (motor seçimi, iş parçacığı düzeni, yetkili dosyalar, kabul kriterleri). Aşama 0 bitmeden başlamaz.

## Kabul kriterleri (aşama 0)
1. Tablo ve WAV dosyaları üretildi; her sayı için donanım, yük koşulu ve yöntem yazıldı. Çalışmayan yol "ÇALIŞTIRILMADI" diye yazılır, tahmin sayı yazılmaz.
2. Ürün derlemesi değişmedi: `cargo build --release --locked` çıktısına yeni paket girmedi (`cargo tree` ile gösterilir); kapılar yeşil.
3. Lisans: kullanılan konuşma örneği, her motorun kodu ve ağırlıkları için kaynak + lisans.

## Elle test (T025-GC) — aşama 1'den sonra
İki gerçek cihazda: fare/klavye/gıcırtı duyulurluğu `Güçlü`ye göre, ses doğallığı, gecikme hissi, oyunda FPS/ping. ÇALIŞTIRILMADI.
