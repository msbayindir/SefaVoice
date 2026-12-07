# T005 — Pipeline thread'leri ve yerel QUIC loopback

**Durum:** ACCEPTED (kısmi) — 2026-12-07, `main-rqaht3` `1873391`, CI 47841355217. Gerçek cihaz kriterleri ÇALIŞTIRILMADI ([REVIEW](../REVIEW.md) T005-GC; adımlar aşağıda "Elle test").

## Amaç
TX ve RX pipeline'larını, motor denetleyicisini ve genişleme noktalarını kurmak; tek makinede gerçek ses cihazı + gerçek (loopback) QUIC bağlantısı üzerinden uçtan uca ses geçirmek. Yalnızca CLI.

## Kapsam dışı
Oturum durum makinesi, eşleşme/SAS, UI (T006). DSP/AI (T008). Uyarlama (T009). Cihaz olayları (T011).

## Önkoşullar
T002, T003, T004 kabul edilmiş.

## Bağımlı görevler
T002–T004. T006 bunu bekler.

## Yetkili dosyalar/modüller
`crates/sv-engine/src/pipeline.rs`, `crates/sv-engine/src/controller.rs`, `crates/sv-tools/src/bin/call.rs`.

## İlgili ADR
[006](../adr/ADR-006-jitter-ve-saat.md), [003](../adr/ADR-003-windows-ses.md), [004](../adr/ADR-004-codec.md), [010](../adr/ADR-010-log-ve-hata.md); [ARCHITECTURE §2](../ARCHITECTURE.md)

## Beklenen davranış ve arayüz sözleşmesi
- **TX thread'i (MMCSS):** capture halkasından oku → mono indirme + 48 kHz'e çevir → `TxStage` zinciri (şimdilik boş/geçirgen) → 20 ms frame biriktir → Opus encode → sınırlı kanal (dolunca en eskiyi at) → `Transport`.
- **RX thread'i (MMCSS):** **yalnızca render uyandırma sinyaliyle** çalışır → jitter buffer'dan çek → decode/FEC/PLC → `RxStage` zinciri (boş) → limiter → tek resampler (hız dönüşümü + kayma) → render halkası.
- Ağdan gelen datagramlar sınırlı SPSC ile jitter buffer'a girer.
- `controller.rs`: `EngineEvent` / `SessionCommand` / `PipelineCommand` yönlendirmesi; pipeline başlat/durdur/yeniden başlat; metrik anlık görüntüsü (atomikler) yayımı.
- `PipelineCommand`: mute, deafen, PTT kapısı (ön-kayıt ve kuyruk süreleriyle), cihaz yeniden açma, kip/profil değişimi — [ARCHITECTURE §6](../ARCHITECTURE.md) semantiğiyle.
- Pipeline thread'i panikte yeniden başlatılır; süreç düşmez.
- `call` aracı: `--listen` / `--connect <adres>` ile aynı makinede iki süreç ya da tek süreçte iki uç; T004'ün test anahtarı/davet API'sini kullanır.

## Devir ekleri (2026-12-07, bağlayıcı — T002–T004 incelemelerinden)
- **Yetkili dosyalar (ek, entegratör onaylı):** `crates/sv-engine/src/**` (yeni alt modüller ve `lib.rs` modül bildirimi), `crates/sv-engine/tests/**`, `crates/sv-engine/Cargo.toml` ve `crates/sv-tools/Cargo.toml` (yalnız workspace'te **zaten bulunan** bağımlılıkları bağlamak ve kullanılmayan `sv-dsp`/`sv-engine` uyarısını gidermek için; yeni dış bağımlılık yok), bunun doğal sonucu olarak `Cargo.lock`. `sv-jitter` içinde yalnız belge/test yorumu düzeltmesi (T003-D1/D2: "kayıp oranı gecikme üst sınırını büyütmemeli" iddiasını "gerileme bekçisi" olarak daralt; kod davranışı değişmez). `sv-core` değişikliği gerekiyorsa **dur ve bildir** (sözleşme değişikliği isteği).
- **TX uyandırma:** kuyruğa yazan thread tüketiciyi frame başına en çok bir kez, bloklamayan tek çağrıyla uyandırır (kullanıcı onaylı istisna, [CLAUDE.md](../../CLAUDE.md)); pipeline `sv-net`'in `tx_wake_signal` yolunu kullanır, 2 ms yoklama yalnız yedek.
- **Susma sözleşmesi (T003-D4):** mute/PTT/DTX susmasında gönderici sıra numarasını artırmaz, **zaman damgası gerçek zamanla ilerler**; susmaya girerken SILENCE bayraklı son paket 2–3 kez (aynı sıra numarasıyla) gönderilir. Testle sabitlenir (kayıp SILENCE sonrası cümle başı kırpılmaz).
- **Bayat ses (T001-Y1 TX tarafı):** TX kuyruğu tüketicisi doluluğa ek olarak yaşa göre de atar; test edilir.
- **Kayma (T003-D5):** `DriftController` → gerçek `rubato` resampler zinciri için uçtan uca test.
- **Zaman damgası (T002-D2):** yakalama QPC damgası/discontinuity bayrağı gerekiyorsa `sv-core` sözleşme isteği olarak bildir; bu görevde zorunlu değil.
- **Allocation koruması:** `call` ikilisi ve pipeline testleri debug derlemede `assert_no_alloc::AllocDisabler`'ı küresel ayırıcı yapar; alt süreç kanaryası ekle.
- **Log (T004-O8, ADR-010):** üçüncü taraf log hedefleri (quinn, rustls, wasapi…) en çok DEBUG; IP/anahtar/davet hiçbir düzeyde yazılmaz. UI hata metni `NetError`'dan üretilir (T004-D12). Otomatik yeniden deneme yazılırsa `AuthRejected(Busy)` için sınırlı bekleme (T004-D11).
- **Elle kriterler** (gerçek cihaz, 30 dk, click ölçümü, pktmon) bu bulut ortamında koşulamaz: "ÇALIŞTIRILMADI" yazılır, kullanıcı için adım adım talimat rapora eklenir.

## Güvenlik / gerçek zamanlı sınırlar
[CLAUDE.md](../../CLAUDE.md) gerçek zamanlı kuralların tamamı. Frame başına süre histogramı ve deadline-miss sayacı zorunlu. Kuyruk boyutları sabit ve gerekçeli. Loglama RT dışı yazıcıya kilitsiz kuyrukla.

## Testler ve ölçüm yöntemi
- CI: sahte cihaz + süreç içi transport + bozma katmanıyla uçtan uca; örnek sürekliliği; mute/PTT bayrağında PLC çalışmaması; panik enjeksiyonu → yeniden başlatma.
- Elle: gerçek cihazla 30 dk loopback; CPU stres altında underrun/overrun ve deadline miss; trafik sayaçları ile pktmon karşılaştırması; fiziksel click ile ilk gecikme ölçümü.

## Kabul kriterleri
- [ ] Gerçek mikrofon → QUIC loopback → kulaklık yolunda ses duyulur (elle, ortam kaydıyla).
- [ ] Sıcak yolda 0 allocation; 30 dk'da underrun/overrun 0 (boşta sistem).
- [ ] RX'in serbest zamanlayıcı kullanmadığı kod incelemesiyle ve testle gösterilmiş.
- [ ] Ölçülen tel bitrate, tahminin ±%15'i içinde ya da sapma açıklanmış.
- [ ] Panik enjeksiyonunda pipeline yeniden başlıyor, süreç yaşıyor.
- [ ] İlk ağızdan-kulağa ölçümü raporlandı (eşik yok).

## Reviewer checklist
- RX'i süren başka bir saat/uyku var mı? Seri iki resampler var mı?
- Kuyruk taşmalarında gerçekten en eski mi atılıyor?
- Genişleme noktaları T008/T009/T011'in `pipeline.rs`'e dokunmadan işini yapmasına yetiyor mu? (N9–N10)
- MMCSS kaydı ve thread kapanışı temiz mi?

## Geri alma yöntemi
[README](README.md).

## Rapor formatı
[README](README.md).

## Elle test (kullanıcının Windows PC'sinde; henüz ÇALIŞTIRILMADI)
Önkoşul: SAC kararı (kendi derlediğimiz `call.exe` çalışabilmeli). Kulaklık tak (hoparlörle yankı olur). Sonuçlar donanım, Windows sürümü ve ses cihazı adıyla birlikte kaydedilir.
1. `call.exe --local --secs 60` — kendi sesini kısa gecikmeyle duymalısın; çıtırtı/kesilme not edilir.
2. `call.exe --local --secs 1800 --expect-clean` — 30 dk; sonunda `CLEAN` yazmalı (underrun/overrun/deadline-miss 0).
3. `call.exe --local --latency --secs 20` — ağızdan-kulağa gecikme tahmini (yöntem: araç çıktısı; gerçek akustik ölçüm T007/T014).
4. İki pencere: `call.exe --listen` ve `call.exe --connect <adres>` — aynı makinede iki süreç.
5. `call.exe --local --loss 0.05 --jitter-ms 15 --secs 60` — kayıp/jitter altında ses anlaşılır kalmalı.
