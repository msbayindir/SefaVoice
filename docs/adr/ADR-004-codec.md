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
- 2026-12-07: T000 S4 sonucu işlendi (aşağıdaki ek).

## Ek A — T000 S4 sonucu (2026-12-07)
Kanıt: `spikes/s4-opus/RESULT.md` (dal `t000/dsp`), CI koşuları 47702753767 ve 47704311245 (bit akışı sütunları iki koşuda birebir aynı); bağımsız inceleme: KRİTİK/YÜKSEK yok. **Sinyaller sentetiktir (konuşma değil); süreler paylaşımlı runner'a aittir.** Mod/LBRR sonuçları donanımdan bağımsızdır; gerçek konuşmayla T003'te yeniden ölçülür.

- `opus` 0.4.0 + `opusic-sys` 0.7.9 MSVC'de derleniyor (cmake 4.x sorunsuz); çalışma zamanı dizesi **libopus 1.6.1**; derleme zamanında indirme yok.
- **"64 kbps'de FEC sessizce kapanabilir" ifadesi libopus 1.6.1 için düzeltildi.** Ölçülen: VOIP, FEC=1, `packet_loss_perc` ≥ 10 iken 32–64 kbps'de 3000/3000 hybrid FB ve LBRR 2304/3000; plp=5'te 64k'da 54/3000 CELT. **Asıl tuzak: `packet_loss_perc = 0` iken FEC=1 hiç LBRR üretmez.**
- **Profiller (güncel):**
  - *Kalite:* ~64 kbps, **VOIP** (AUDIO 64k FEC0 saf CELT'e geçer), FEC kapalı (VOIP 64k FEC0: 2583 hybrid / 417 CELT), koruma PLC.
  - *Dayanıklı:* 32–40 kbps, VOIP, FEC=1, **`packet_loss_perc` = max(ölçülen kayıp, 10)**; **bitrate alt sınırı 32 kbps** (24k + FEC + plp10 bandı WB'ye düşürür; 24k + plp5'te LBRR yok).
  - Bu, §3.7'deki 24 kbps kademesini FEC'li profilde kullanılmaz kılar; 24 kbps yalnızca FEC'siz son çare kademesidir.
- FEC kurtarma, sentetik sinyalde dalga biçimi SNR'ı 18–29 dB (PLC ≈ 2 dB): LBRR gerçekten üretiliyor ve çözülüyor. Algısal kalite ölçülmedi.
- Süre (runner, bilgi amaçlı): encode medyan ≈ 246 µs / p99 ≈ 466 µs; decode medyan ≈ 39 µs / p99 ≈ 67 µs (20 ms frame).
- **DRED/OSCE:** `opus` 0.4 sarmalayıcısında CTL yok. `opusic-sys` `dred`/`osce` feature'larıyla derleniyor, CTL'ler OK dönüyor, ağırlıklar kaynakta gömülü. T009'da gerekirse ham FFI (`unsafe`, entegratör onayı) ile; kalite ölçülmedi.
