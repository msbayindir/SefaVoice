# ADR-006 Jitter buffer, RX saati ve kayma

- **Durum:** Kabul edildi (plan aşaması). Uygulamayla **doğrulanmadı**; aşağıdaki doğrulama adımları sonucu değiştirebilir.
- **Tarih:** 2026-12-06
- **Karar veren:** Fable (baş mimar); bağımsız denetim kaydı: [../REVIEW.md](../REVIEW.md)
- **İlgili görevler:** T003, T005, T009

## Bağlam
Ürün gereksinimleri ve araştırma kanıtı: [../PLAN.md](../PLAN.md) §0 ve [../RESEARCH.md](../RESEARCH.md).

## Karar, gerekçe, alternatifler ve fallback
- **RX saat sözleşmesi:** RX pipeline'ı **render talebiyle** sürülür — render thread'i halka alt eşiğin altına inince RX'i uyandırır; RX serbest zamanlayıcıyla çalışmaz (üçüncü saat yok). Tek `rubato` 5.1 `Async` örneği RX'te hem hız dönüşümünü hem kayma düzeltmesini yapar (seri iki resampler yok).
- MVP (T003): kendi `sv-jitter` — sıra/zaman damgası halkası, sabit hedef, geç paket atma, PLC/FEC çağrı noktaları, **DTX/susturma boşluğunu kayıptan ayıran başlık bayrağı**; sahte saatle deterministik.
- T009: uyarlamalı hedef (jitter yüzdeliği, 20–200 ms), hızlandır/yavaşlat; `neteq` 1.0.4 için 1 günlük zaman kutulu spike (Windows ve harici Opus bağlama doğrulanmadı).
- Kayma: jitter buffer doluluğu → yavaş PI → resampler oranı (±%0.1–0.5).

## Doğrulama
T003: sahte saatle deterministik testler. T005: render talebiyle sürülen RX'in gerçek cihazda underrun üretmediği. T009: 60 dk'da tampon derinliği hedefin ±10 ms içinde; neteq spike sonucu.

## Değişiklik kaydı
- 2026-12-06: İlk sürüm (plan revizyon 4).
