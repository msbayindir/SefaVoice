# ADR-003 Windows ses G/Ç: `wasapi` crate (0.28) — birincil; cpal 0.18 — fallback

- **Durum:** Kabul edildi (plan aşaması). Uygulamayla **doğrulanmadı**; aşağıdaki doğrulama adımları sonucu değiştirebilir.
- **Tarih:** 2026-12-06
- **Karar veren:** Fable (baş mimar); bağımsız denetim kaydı: [../REVIEW.md](../REVIEW.md)
- **İlgili görevler:** T000, T002, T011

## Bağlam
Ürün gereksinimleri ve araştırma kanıtı: [../PLAN.md](../PLAN.md) §0 ve [../RESEARCH.md](../RESEARCH.md).

## Karar, gerekçe, alternatifler ve fallback
- Event-driven shared mode; capture/render thread'leri bizde; MMCSS bizde; cihaz bildirimleri crate'ten. `AudioBackend` trait'i + sahte cihaz.
- **Biçim uzlaşması sözleşmesi:** cihazın karışım biçimi (ör. 44.1 kHz, stereo, i16) kabul edilir; mono'ya indirme ve 48 kHz'e çevirme pipeline'da yapılır; biçim değişirse akış yeniden açılır. Exclusive mode kullanılmaz.
- Başlangıç periyodu 10 ms. IAudioClient3 düşük periyot isteğe bağlı sonraki optimizasyon (wasapi-rs desteği **doğrulanmadı**; gerekirse ham COM).
- **Ducking:** tetikleyici yalnızca kategori değil, varsayılan iletişim cihazında akış açılmasıdır. Hipotez: Communications kategorisi kullanma + `IAudioSessionControl2::SetDuckingPreference(TRUE)` (bu API sayfası **doğrulanmadı**). Default/Communications × RAW matrisi T002'de ölçülür.
- **Bluetooth:** mikrofon açılınca Windows HFP'ye geçer; engellenemez. Algıla, uyar, ayrı mikrofon öner, biçim değişimini atlat.
- Donanım çıkışından sonraki fiziksel cızırtı uygulamayla garanti olarak düzeltilemez.

## Doğrulama
T000/S6: cpal ↔ wasapi-rs loopback gecikmesi; Default/Communications × RAW × ducking matrisi. T002: callback'te 0 allocation, glitch sayacı, cihaz biçimi uzlaşması. T011: cihaz çıkar/tak, Bluetooth.

## Değişiklik kaydı
- 2026-12-06: İlk sürüm (plan revizyon 4).
