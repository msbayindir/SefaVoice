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
- 2026-12-07: T000 S6 sonucu işlendi (aşağıdaki ek).

## Ek A — T000 S6 sonucu (2026-12-07)
Kanıt: `spikes/s6-audio-io/RESULT.md` (dal `t000/win`); bağımsız inceleme: KRİTİK/YÜKSEK yok. **Karar kuralı SONUÇSUZ:** CI runner'ında ses uç noktası yok (`0x80070490`), PC-A'da SAC yerel ikiliyi engelliyor → hiçbir ses ölçümü yapılmadı. Birincil seçim (wasapi) **ölçümle değil, yetenek farkıyla** korunuyor:
- Kaynak düzeyinde doğrulandı (çalışma zamanı DOĞRULANMADI): `wasapi` 0.28.0'da IAudioClient3 (`get_shared_mode_engine_period`, `initialize_shared_audio_stream`), akış kategorisi + RAW (`set_properties`, `Initialize`'dan önce), `set_ducking_preference`, `get_stream_latency`, yakalama paketinde discontinuity bayrağı/QPC damgası var. `cpal` 0.18.2'de bunların **hiçbiri yok** → cpal fallback'ine düşülürse kategori/RAW/ducking/IAudioClient3 kaybedilir; fallback maddesi bu kayıpla birlikte okunur.
- MMCSS iki crate'te de uygulamanın sorumluluğundadır. Kayıt, ses thread'i **başlatılırken** yapılır (callback içinde ilk çağrıda değil); tanıtıcı `!Send` sarmalayıcıda tutulur ve aynı thread'de geri alınır.
- `read_from_device(&mut [u8])` kullanılır; `read_from_device_to_deque` (tampon büyütebilir) yasak.
- Spike derlenir, birim testleri ve clippy CI'da geçer; `probe`, `matrix [--ac3]`, `jitter`, `loopback-latency`, `ducking-test` komutları hazırdır. **T002'nin ilk işi** bu komutları gerçek cihazda koşmaktır (SAC kararından sonra PC-A'da ya da PC-B'de); periyot, kategori×RAW×ducking varsayılanı ve fiziksel gecikme o zaman kesinleşir.
