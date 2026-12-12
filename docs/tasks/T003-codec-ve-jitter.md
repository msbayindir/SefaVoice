# T003 — Codec, sabit jitter buffer, resampler/limiter

**Durum:** ACCEPTED (kısmi) — 2026-12-07, `main-rqaht3` `43dc351`; gerçek konuşmayla ölçüm ve önbelleksiz MSVC derlemesi doğrulanmadı ([REVIEW](../REVIEW.md) "T003")

## Amaç
Opus sarmalayıcısı, deterministik sabit hedefli jitter buffer, resampler/limiter temelleri ve çevrimdışı kayıp simülasyonu aracı.

## Kapsam dışı
Uyarlamalı jitter/bitrate (T009), DRED/OSCE/Deep PLC (T009 spike), AI ve APM (T008), ağ.

## Önkoşullar
T001 kabul edilmiş; S4 sonucu.

## Bağımlı görevler
T001. T005 bunu bekler. T002 ve T004 ile paralel.

## Yetkili dosyalar/modüller
`crates/sv-codec/**`, `crates/sv-jitter/**`, `crates/sv-dsp-core/**`, `crates/sv-tools/src/bin/codec_sim.rs`.

## İlgili ADR
[004](../adr/ADR-004-codec.md), [006](../adr/ADR-006-jitter-ve-saat.md)

## Beklenen davranış ve arayüz sözleşmesi
- **`sv-codec`:** 48 kHz mono, 20 ms (10 ms seçilebilir); `VOIP`; VBR; complexity 10; `EncoderControl` uygulaması (bitrate, FEC, `packet_loss_perc`, DTX). Decode: normal, FEC (`decode_fec`), PLC (veri yok). Çıktı tamponları çağırandan gelir. TOC baytından mod okuma yardımcı işlevi.
- **Profiller:** `Kalite` (~64 kbps) ve `Dayanıklı` (32–40 kbps + FEC) sabitleri S4 histogramına göre.
- **`sv-jitter`:** sabit kapasiteli sıra/zaman damgası halkası; sabit hedef gecikme; geç ve yinelenen paket atma; yeniden sıralama; eksikte "FEC dene → PLC" kararı; **susturma/DTX bayrağı** kayıp sayılmaz; `JitterPolicy` genişleme noktası; istatistikler (kayıp, geç, PLC, derinlik). Zaman dışarıdan verilir (sahte saat).
- **Kayma denetleyicisi:** tampon doluluğu → yavaş PI → oran düzeltmesi (±%0.1–0.5 sınırlı).
- **`sv-dsp-core`:** `rubato` `Async` sarmalayıcı (allocation'sız `process_into_buffer`, çalışma zamanında oran), mono indirme, örnek türü dönüşümü, yumuşak limiter.
- **`codec_sim`:** dosyadan ses → encode → tohumlu kayıp/jitter → jitter buffer → decode → dosya; PLC oranı ve mod histogramı çıktısı.

## Güvenlik / gerçek zamanlı sınırlar
Encode/decode/jitter/resample sıcak yolunda allocation yok; tüm kapasite kurulumda ayrılır. Paket uzunluğu (≤1275 B), sıra ve zaman damgası aralık denetimi: kötü niyetli girdi bellek büyütemez veya panik üretemez.

## Testler ve ölçüm yöntemi
- Birim + özellik testleri: rastgele paket dizilerinde bellek sınırı, monoton oynatma, bayraklı boşlukta PLC çalışmaması.
- Kayma testi: ±200 ppm sahte saatle 10 dk simülasyonda derinlik sınır içinde.
- `criterion` ya da basit sayaçla encode/decode/resample µs (ortam kaydıyla).
- TOC histogramı: bitrate × FEC × `packet_loss_perc`.

## Kabul kriterleri
- [ ] CI'da tüm testler deterministik geçer (sahte saat; duvar saati yok).
- [ ] FEC yolunun gerçekten kullanıldığı kanıtlı: `Dayanıklı` profilde %5 kayıpta PLC oranı FEC kapalıya göre düşük (sayılarla).
- [ ] `Kalite` ve `Dayanıklı` profillerinin TOC mod histogramı raporda.
- [ ] Sıcak yolda 0 allocation.
- [ ] Bozuk/aşırı büyük paket ve aşırı sıra atlaması panik veya sınırsız bellek üretmez (test).
- [ ] Temiz MSVC + cmake ortamında derlenir (CI çıktısı).

## Reviewer checklist
- Jitter buffer'da duvar saatine gizli bağımlılık var mı?
- FEC/PLC karar sırası ADR-004 ile uyumlu mu; FEC için bir sonraki paketin varlığı doğru denetleniyor mu?
- Resampler oran değişiminde tıklama/süreksizlik üretiyor mu (test var mı)?
- libopus hata kodları yutuluyor mu?

## Geri alma yöntemi
[README](README.md).

## Rapor formatı
[README](README.md).
