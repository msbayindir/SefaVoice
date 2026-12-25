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

### Aşama 0 sonucu (2026-12-24)
Gerçek kayıtlarla (ESC-50, CC0/CC-BY; depoda yok): DFN3 + `Güçlü` kapısı kelime aralarında ortanca −44…−49 dB (`Güçlü` −10…−29 dB), konuşma üstünde −3…−4 dB, fare tıkında iyileşme yok. Konuşma bozulması ölçümlerde `Güçlü`den az. Yalnız ölçüm; kulakla doğrulama kullanıcıda. RNNoise ve DFN3-LL elendi (maliyet, ağırlık lisansı). **Kullanıcı kararı (2026-12-25): uygula.**

### Aşama 1 — ürüne ekleme (entegratör tasarımı)
1. **Motor:** standart DeepFilterNet3 (48 kHz, 10 ms hop, 30 ms algoritmik gecikme) + `Güçlü`nün konuşma algılayıcı kapısı (karar gürültülü girişten, kazanç motor çıkışına; aşama 0'daki "DFN3+gate" yolu). `NsMode::High` (türde zaten var) bu motora bağlanır.
2. **Bağımlılık (entegratör kuyruğu, önce bu yapılır — aşama 1a):** tercih sırası (a) crates.io `deep-filter-rt` (tract 0.23), (b) üst akım `deep_filter` git `rev` sabitli. Sert ölçütler: `cargo deny check` ve `cargo audit` **yeni istisna olmadan** temiz; kod ve ağırlık lisansı izin listesinde ve kaynağıyla yazılı; ağırlıklar pakette gömülü (derlemede/çalışmada indirme yok); `x86_64-pc-windows-msvc` ve `aarch64-apple-darwin` için tür denetimi geçer; çıktı aşama 0'da ölçülen DFN3 ile eşdeğer (aynı ağırlıklar; fark raporlanır). Ölçütlerden biri sağlanamıyorsa **dur ve raporla** (istisna/çatal kararı entegratörün).
3. **Cargo özelliği:** motor `sv-dsp`te `ai-ns` özelliği arkasında; yalnız `sv-app` açar. Özellik kapalıyken derleme ve davranış bugünküyle aynı.
4. **İş parçacığı:** tract hop başına ayırma yapar → motor **yalıtılmış işçi iş parçacığında** çalışır (`isolated.rs` düzeni): önceden ayrılmış, sınırlı SPSC kuyruklar; ses/TX yolunda ayırma, kilit, log, sistem çağrısı yok (tek istisna: blok başına en çok bir `unpark`). Model yükleme işçide ve **yalnız `Yüksek` seçilince** yapılır; seçili değilken bellek/CPU maliyeti sıfırdır. Yükleme sürerken ses `Hafif` yolundan akar.
5. **Yetişememe:** işçi süresinde dönmezse o blok için en eski ses düşmez, **`Hafif` çıktısı kullanılır**; tekrarlarsa histerezisle `Hafif`e düşülür (`fallback.rs`) ve arayüz bunu sabit bir yazıyla söyler. Birikme yok, eski ses yeniden gönderilmez.
6. **Gecikme:** kademenin toplam ek gecikmesi (30 ms + kuyruk) ölçülür, boru hattına beyan edilir ve arayüz yazısında ms olarak geçer. Jitter tamponu hedefleri ve diğer tamponlar değişmez.
7. **Değişmezlik:** `Ham`, `Hafif`, `Güçlü` yollarının çıktısı bit düzeyinde aynı kalır (testle gösterilir). Varsayılan `Hafif`.
8. **Arayüz:** gürültü engelleme seçimine üçüncü seçenek — TR "Yüksek (yapay zekâ)", EN "High (AI)"; altında kısa açıklama: ne yapar, sınırı (konuşurken araya giren sesleri tam silmez), ek gecikme. Motor derlenmediyse (özellik kapalı/platform) seçenek gösterilmez; saklanmış `High` o durumda `Hafif` gibi davranır.
9. **Paket:** üçüncü taraf lisans metinleri (`licenses/`, `about.toml`) güncellenir. Telemetri, kayıt, ağ yok.
10. macOS deneme sürümü derlenmeye devam eder; motor orada derlenemiyorsa özellik macOS'ta kapatılır ve raporlanır.

**Aşama 1a sonucu ve entegratör kararları (2026-12-25):** seçilen çalıştırıcı `deep-filter-rt` =0.2.0 (tract 0.23.12; kod ve ağırlık MIT OR Apache-2.0; ağırlıklar gömülü ve üst akım `7b14b89` ile SHA-256 eşit; aşama 0 DFN3 çıktısından fark ≤ −129 dB; 61 yeni paket). `cargo audit` temiz. `cargo deny` tek noktada kaldı: `tiny-keccak` 2.0.2 (CC0-1.0), yalnız derleme zamanı proc-macro zincirinde, ikiliye bağlanmıyor → **yalnız bu crate için lisans istisnası** `deny.toml`e entegratörce eklendi (kamu malı adaması; mevcut crate'e özel istisna düzeni). Üst akım `deep_filter` (git) elendi: 3 güvenlik/bakım kaydı ve git kaynağı. Çalışma alanı `rust-version` 1.96'ya çıkarılabilir (sabit araç zinciri 1.100.1). `isolated.rs` ve `fallback.rs` yalnız yer tutucuymuş: düzen bu görevde sıfırdan kurulur. Çalıştırıcı panikleyebilir → işçi paniği yakalar ve `Hafif`e düşer; çalıştırıcının `log` çağrıları için arka uç bağlanmaz. `cargo-about` aynı istisnayı isterse `about.toml`e yalnız o crate için eklenir.

**Yetkili dosyalar (aşama 1):** kök `Cargo.toml`, `Cargo.lock`, `fuzz/Cargo.lock` (yalnız zorunlu kenar), `about.toml`, `licenses/**`, `crates/sv-dsp/**`, `crates/sv-app/Cargo.toml`, `crates/sv-app/src/{ui.rs,app.rs}`, `crates/sv-app/src/vm/{settings.rs,i18n.rs,warnings.rs}`, `crates/sv-tools/src/bin/dsp_eval.rs`, `sv-engine` içinde yalnız `NsMode` → zincir kurulumunun yapıldığı dosya(lar) ve ilgili testler. `deny.toml` ve `sv-core` **değişmez**; gerekiyorsa dur ve raporla.

**Kabul kriterleri (aşama 1):**
1. Kapılar: fmt, check, clippy `-D warnings`, test ×2, release, `cargo deny check`, `cargo audit`; Windows çapraz clippy; macOS tür denetimi.
2. Testler: ses iş parçacığı tarafında `assert_no_alloc` (gönder/al yolu); beyan edilen = ölçülen gecikme; yavaş sahte motorla geri düşme ve geri dönme; `Ham/Hafif/Güçlü` çıktısı değişmedi; `Yüksek` çıktısı aşama 0 referansıyla tolerans içinde; kip değişiminde tık/süreksizlik sınırı; özellik kapalıyken derleme.
3. Ölçüm: blok süresi p50/p99/en çok (işçi), ek gecikme, ikili boyut farkı (Linux; Windows CI paketinden), model yükleme süresi — donanım ve yöntemle.
4. Mutasyon denemeleri (en az 6) ve sonuçları.
5. Bağımsız denetim; kritik/yüksek açık yok.

### Aşama 1 ek tur (denetim 1 sonrası, 2026-12-25)
- **T025-Y1 (YÜKSEK):** `tract-linalg` 0.23.12 Windows'ta ilk model yüklemesinde önbellek boyutunu öğrenmek için `wmic` sürecini başlatıyor (`cache.rs` `detect()`). Ürün dış süreç başlatmaz. Çözüm sırası: (a) üst akımın desteklediği, süreç başlatmadan önbellek bilgisini veren/önceden dolduran bir yol varsa o (kaynakla kanıtlanır); (b) yoksa `third_party/tract-linalg-0.23.12/` altında **en küçük farkla** yamalı kopya (`detect()` Windows'ta `CacheInfo::default()` döner; CPUID zaten tamamlar) + kök `Cargo.toml` `[patch.crates-io]`; yamanın ne olduğu ve nedeni kopyanın yanında `SEFAVOICE-PATCH.md` dosyasında. Her iki durumda Windows CI adımı: paketlenen `SefaVoice.exe` içinde `wmic` dizgisi yok (yoksa adım kırmızı).
- **T025-D1…D4:** iş parçacığı açılamazsa yeniden denenebilsin (ya da yazı düzeltilsin); eksik testler (kapalı kapıda geç blok, boşta bırakınca iş parçacığı biter, blok başına en çok bir uyandırma, yeni koşuda yeniden başlama, yeniden yüklemede koruma sıfırlanır); CI'da özellik kapalı derleme adımı; mikrofon testinde de `Yüksek` düşünce/bozulunca aynı not.
- **Ek yetkili dosyalar:** `third_party/**`, `.github/workflows/ci.yml`, `crates/sv-app/src/` içinde mikrofon testi notu için gereken dosya(lar).

## Kabul kriterleri (aşama 0)
1. Tablo ve WAV dosyaları üretildi; her sayı için donanım, yük koşulu ve yöntem yazıldı. Çalışmayan yol "ÇALIŞTIRILMADI" diye yazılır, tahmin sayı yazılmaz.
2. Ürün derlemesi değişmedi: `cargo build --release --locked` çıktısına yeni paket girmedi (`cargo tree` ile gösterilir); kapılar yeşil.
3. Lisans: kullanılan konuşma örneği, her motorun kodu ve ağırlıkları için kaynak + lisans.

## Elle test (T025-GC) — aşama 1'den sonra
İki gerçek cihazda: fare/klavye/gıcırtı duyulurluğu `Güçlü`ye göre, ses doğallığı, gecikme hissi, oyunda FPS/ping. ÇALIŞTIRILMADI.
