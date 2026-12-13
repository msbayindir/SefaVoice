# T008 — DSP zinciri ve AI gürültü bastırma bake-off'u

**Durum:** Kademe A ACCEPTED (kısmi) — 2026-12-12, `main-rqaht3` `5fb5fe3`, CI 49018963148; gerçek cihazda dinleme ÇALIŞTIRILMADI ([REVIEW](../REVIEW.md) T008-GC). Kademe B PLANNED (M1'den sonra; ilk işi T008A-D1…6).

## Amaç
Giden ve gelen ses işleme zincirlerini kurmak; `Ham` / `Hafif` / `Yüksek (AI)` kiplerini sağlamak; AI adayını kontrollü A/B ve ölçümle seçmek.

## Kapsam dışı
Uyarlamalı ağ (T009). Hoparlörde oyun sesinin yankısı için sistem loopback referansı. Kendi model eğitimi.

## Önkoşullar
T007 kabul edilmiş (M1). S5 sonucu. Değerlendirme ses kümesi hazır ([TEST_PLAN §5](../TEST_PLAN.md)).

## Bağımlı görevler
T007. T012 bunu bekler. T009, T010, T011 ile paralel.

## Yetkili dosyalar/modüller
`crates/sv-dsp/**`, `crates/sv-ai/**`, `models/**`, `crates/sv-tools/src/bin/dsp_eval.rs`. `pipeline.rs`'e **yazılmaz**; `TxStage` / `RxStage` / `NoiseSuppressor` kullanılır.

### Kapsam ve sıra kararı (entegratör, 2026-12-12 — bağlayıcı)
Kullanıcı Windows PC'sinden uzakta; M1 (T007) koşulamıyor. Beklemek yerine T008 **iki kademeye** bölündü (plan sapması: "T007 kabul edilmiş" önkoşulu kademe A için kaldırıldı):
- **Kademe A (şimdi):** klasik zincir — `Ham` ve `Hafif` kipleri (HPF → tek NS motoru [sonora NS; nnnoiseless karşılaştırma adayı] → AGC2 → limiter), giden zincir; gelen zincir geçirgen. Varsayılan `Hafif`. Devir eklerinin tümü (denormal, gecikme beyanı, susturma/gizlilik). `dsp_eval` yalnız **sentetik** sinyallerle (gerçek değerlendirme kümesi yok; ViSQOL/DNSMOS bu kademede yok). AEC3 bu kademede **bağlanmaz** (varsayılan kapalı; kademe B). Yeni bağımlılık yok (`sonora`, `nnnoiseless` zaten workspace'te); `Cargo.lock` değişmemeli.
- **Kademe B (M1'den sonra):** AI bake-off, AEC, kör dinleme, iki PC'de süre ölçümü, model lisansları.
- **Ek yetkili dosyalar (kademe A):** `crates/sv-app/src/**` (yalnız zincir fabrikalarının bağlanması ve "Gürültü azaltma" aç/kapa kutusu), `crates/sv-engine/tests/**` (gizlilik/gecikme testleri), `crates/sv-tools/src/bin/call.rs` (yalnız `--ns ham|hafif` bayrağı; varsayılan davranışı CI için değişmeyecekse). `pipeline*` ve `sv-core` **yasak**; sözleşme yetmiyorsa dur ve bildir.
- Kademe A kabulü: kod + CI; gerçek cihazda dinleme ve süre ölçümü **T008-GC** olarak kullanıcıya kalır.

### Kademe B sıra kararı (entegratör, 2026-12-13 — bağlayıcı)
Ön araştırma ([RESEARCH](../RESEARCH.md) "T008 kademe B ön araştırması"): bugün hiçbir AI adayı sert ölçütlerin tümünü açıkça geçmiyor (40 ms gecikme; en umut verici çalıştırıcı tek günlük, testsiz bir crate; tam bant korunumu doğrulanmadı). Bake-off'un geçme kuralı iki dinleyici ve iki PC ister; AEC gerçek cihaz (saat kayması) olmadan doğrulanamaz. **Karar: kademe B, T012 ve T013'ten sonra, kullanıcı Windows'a dönünce yürür.** Ürün `Hafif` varsayılanıyla tamamlanır; arayüzde `Yüksek (AI)` ve AEC "henüz yok". Kullanıcı isterse yalnız çevrim dışı değerlendirme spike'ı (aday × sadakat/süre/allocation, sentetik) daha önce yapılabilir; ürüne bağımlılık eklemez.

## İlgili ADR
[005](../adr/ADR-005-dsp-ve-ai.md), [009](../adr/ADR-009-paketleme.md)

## Beklenen davranış ve arayüz sözleşmesi
- **Giden zincir (`TxStage`):** DC/HPF → (AEC3, zaman damgalı render referansıyla; varsayılan kapalı, "hoparlör kullanıyorum" anahtarı) → **tek** NS motoru → AGC2 → limiter. Sıra A/B ile kesinleşir.
- **Gelen zincir (`RxStage`):** isteğe bağlı hafif işlem, **varsayılan kapalı**; gönderen "NS uygulandı" bayrağı gönderdiyse AI çalışmaz.
- **`NoiseSuppressor` uygulamaları:** geçirgen (`Ham`), sonora NS ve/veya nnnoiseless (`Hafif`), tract tabanlı AI adayları.
- **AI bake-off sert ölçütleri:** 48 kHz tam bant çıkış (16 kHz model yalnızca alt bant bant-bölme şemasıyla); kod **ve ağırlık** lisansı açıkça dağıtıma uygun; tract'te çalışır; iki PC'de deadline içinde.
- Model yükleme pipeline dışında; SHA-256 özeti ikilide; uyuşmazlıkta yüklenmez ve `Hafif`e düşülür; boyut sınırı.
- **Deadline koruması:** NS frame süresi p99 bütçeyi aşarsa histerezisle `Hafif`e düş; `EngineEvent` ile UI'ya bildir.
- 50 Hz/harmonik uğultu ve impuls/click için hafif filtreler **yalnızca** A/B'de ünsüzleri ve transiyentleri bozmadığı gösterilirse eklenir.
- `dsp_eval`: dosya kümesi üzerinde kip/zincir karşılaştırması; SI-SDR, STOI, ViSQOL, DNSMOS; frame süre histogramı.

## Devir ekleri (2026-12-07, bağlayıcı — T005 incelemesinden)
- **Denormal:** RxChain ve TxChain **girişinde** `flush_denormals` uygulanır (bugün aşamalar süpürülmemiş girdi alıyor: RX'te çözücünün ≈1e-34 değerleri, TX'in 48 kHz yolunda ham yakalama). Her aşama için sayısal sessizlikte süre testi.
- **Gecikme beyanı (T005-D7):** gecikme ekleyen her aşama `latency_samples()` değerini doğru bildirir ve testle sabitlenir; yanlış beyan, susturma öncesi sesi açılıştan sonra gönderir.
- **Susturma:** aşamalar `TxContext::muted` iken sıfır girdiyle kararlı çalışır; gizlilik kuralı ("mute/deafen etkinken yakalanan hiçbir örnek gönderilmez") aşama eklenince `privacy` testleriyle yeniden doğrulanır.
- **AEC referansı:** `take_aec_reference()` / `renew_aec_reference()` kullanılır; cihaz zamanı hizası gerekiyorsa `sv-core` sözleşme isteği (T002-D2).
- Zincir, `set_tx_chain_factory` / `set_rx_chain_factory` genişleme noktalarından bağlanır; `pipeline.rs`'e yazılmaz.

## Güvenlik / gerçek zamanlı sınırlar
Aşamaların `process` yolunda allocation yok; model durumu önceden ayrılır. Model dosyası güvenilmeyen girdidir (özet + boyut denetimi). `ort` kullanılırsa `default-features = false` ve yalnızca statik bağlama. Ağırlık lisansı belirsiz model depoya ve dağıtıma **girmez**.

## Testler ve ölçüm yöntemi
[TEST_PLAN §5](../TEST_PLAN.md). Kör A/B: iki dinleyici (iki kardeş), ≥10 klip çifti. Algoritmik gecikme impuls ile ölçülür. Frame süresi p50/p95/p99 iki PC'de, oyun yükü altında da. Çift bastırma testi (gönderen+alıcı AI) dinlemeyle.

## Kabul kriterleri
- [ ] Üç kip çalışır ve çalışma zamanında değiştirilebilir.
- [ ] Bake-off raporu: aday × (lisans, gecikme, metrikler, p99 süre iki PC'de, dinleme sonucu). 
- [ ] AI varsayılan olacaksa geçme kuralı sağlanmış: ≥%70 tercih/eşit, "robotik" işaretli klip yok, SI-SDR `Hafif`ten düşük değil, deadline iki PC'de geçiyor. Sağlanmıyorsa varsayılan `Hafif` kalır ve bu açıkça yazılır.
- [ ] Frame süresi p99 < frame periyodunun %50'si (seçilen varsayılan kipte, iki PC'de).
- [ ] Deadline fallback ve model özeti uyuşmazlığı testleri geçer.
- [ ] Dağıtılacak her modelin lisans dosyası `licenses/` altında.
- [ ] ADR-005 için değişiklik önerisi (seçilen model, zincir sırası, AEC varsayılanı) teslim edildi.

## Reviewer checklist
- Karşılaştırmalar aynı kümede mi; farklı veri kümesi puanları yan yana konmuş mu?
- AI aşamasında gizli allocation ya da thread havuzu (tract/ort iç thread'leri) var mı?
- Lisans kanıtı (dosya/URL + tarih) her model için var mı?
- Limiter ve AGC pompalama/kırpma üretiyor mu (ölçüm var mı)?

## Geri alma yöntemi
[README](README.md). Varsayılan kip `Hafif`e döndürülerek AI devre dışı bırakılabilir.

## Rapor formatı
[README](README.md) + bake-off tablosu.

## Elle test — kademe A (tek PC yeter; henüz ÇALIŞTIRILMADI)
Paket: yeşil CI koşusunun `sefavoice-windows-x64` çıktısı.
1. `call.exe --local --secs 60 --ns light` (kendi sesini duyarsın) ve karşılaştırma için `--ns none`: fan/oda uğultusu ne kadar azalıyor; ses doğal mı; "s/ş/f" sesleri kayboluyor mu; konuşma aralarında arka plan dalgalanıyor ("nefes alıyor") mu; alçak sesle konuşunca arka plan hışırtısı rahatsız edici biçimde yükseliyor mu.
2. Çıktının sonundaki özet: `summary.result` CLEAN mi; `a.tx` p99 süresi.
3. Uygulamada görüşme sırasında "Gürültü azaltma" kutusunu aç/kapa: tık ya da patlama var mı (iki PC gerekir; M1 ile birlikte).
4. Sustur → hemen aç: kısık bir kuyruk duyuluyor mu.
