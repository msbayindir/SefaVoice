# T005 — Pipeline thread'leri ve yerel QUIC loopback

**Durum:** PLANNED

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
