# ADR-004 Codec: libopus 1.6.x (`opus` 0.4 → `opusic-sys` 0.7; derlemede cmake)

- **Durum:** Kabul edildi (plan aşaması). Uygulamayla **doğrulanmadı**; aşağıdaki doğrulama adımları sonucu değiştirebilir.
- **Tarih:** 2026-12-06
- **Karar veren:** Fable (baş mimar); bağımsız denetim kaydı: [../REVIEW.md](../REVIEW.md)
- **İlgili görevler:** T000, T003, T009

## Bağlam
Ürün gereksinimleri ve araştırma kanıtı: [../PLAN.md](../PLAN.md) §0 ve [../RESEARCH.md](../RESEARCH.md).

## Karar, gerekçe, alternatifler ve fallback
- 48 kHz mono, 20 ms, `VOIP` uygulaması, VBR, complexity 10.
- **FEC (LBRR) yalnızca SILK/hybrid modda çalışır; 64 kbps mono SILK↔CELT eşiğine yakındır ve FEC sessizce kapanabilir.** Bu yüzden iki açık profil:
  - **Kalite:** ~64 kbps, mod ne çıkarsa (büyük olasılıkla CELT/hybrid sınırı), FEC'ye güvenilmez; koruma PLC (ileride DRED).
  - **Dayanıklı:** 32–40 kbps hybrid + FEC=1 + `packet_loss_perc` ölçülen kayıptan.
  - Geçiş ölçülen kayba göre, histerezisli. FEC kurtarma için jitter buffer'da ≥1 frame gerekir.
- **T003 kapısı:** her bitrate × FEC ayarı için TOC baytından mod histogramı loglanır; profiller buna göre kesinleşir.
- DTX: varsayılan kapalı (A/B). DRED / Deep PLC / OSCE: sarmalayıcı desteği ve ağırlık gömme **doğrulanmadı** → MVP dışı, T009'da spike.

## Doğrulama
T000/S4 ve T003: bitrate × FEC × uygulama için TOC mod histogramı; encode/decode µs ölçümü; temiz MSVC + cmake derlemesi. T009: profil geçişi, kayıp simülasyonunda FEC açık/kapalı.

## Değişiklik kaydı
- 2026-12-06: İlk sürüm (plan revizyon 4).
