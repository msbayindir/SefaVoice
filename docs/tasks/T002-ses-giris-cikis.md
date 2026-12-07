# T002 — Ses giriş/çıkış ve yerel loopback

**Durum:** ACCEPTED (kısmi, 2026-12-07) — kod kabul; gerçek cihaz kabul kriterleri açık ([REVIEW](../REVIEW.md) T002-GC)

## Amaç
WASAPI üzerinden gerçek zamanlı güvenli capture ve render; sahte cihaz; mikrofon→kulaklık loopback aracı; callback enstrümantasyonu.

## Kapsam dışı
DSP, codec, ağ. Cihaz değişimi/çıkarma olaylarının işlenmesi (T011). IAudioClient3 düşük periyot (isteğe bağlı sonraki optimizasyon).

## Önkoşullar
T001 kabul edilmiş; S6 sonucu.

## Bağımlı görevler
T001. T005 bunu bekler. T003 ve T004 ile paralel.

## Yetkili dosyalar/modüller
`crates/sv-audio-io/**` (olay modülü hariç — T011), `crates/sv-tools/src/bin/loopback.rs`.

## İlgili ADR
[003](../adr/ADR-003-windows-ses.md), [006](../adr/ADR-006-jitter-ve-saat.md), [010](../adr/ADR-010-log-ve-hata.md)

## Beklenen davranış ve arayüz sözleşmesi
- `AudioBackend` uygulaması: `wasapi` crate, event-driven shared mode, 10 ms periyot; capture ve render ayrı thread'lerde, MMCSS kayıtlı.
- Cihaz listeleme; varsayılan ya da kimlikle seçilen cihazı açma.
- **Biçim uzlaşması:** cihazın karışım biçimi kabul edilir ve çağırana bildirilir (hız, kanal, örnek türü). Dönüşüm pipeline'ın işidir.
- Capture → `rtrb` SPSC üreticisi; render ← SPSC tüketicisi. Render tarafı halka alt eşiğin altına inince **uyandırma sinyali** verir (RX'i süren saat — ADR-006). Halka boşsa sessizlik yazılır ve underrun sayılır.
- Render thread'i cihaza yazdığı örnekleri zaman damgasıyla ikinci bir SPSC'ye kopyalayabilir (AEC referansı; varsayılan kapalı).
- Akış kategorisi ve ducking: S6 sonucuna göre varsayılan; yapılandırılabilir.
- Sahte cihaz: sinüs/dosya üreten kaynak, örnek sayan yutak; ayarlanabilir saat kayması.
- Sayaçlar: callback süre histogramı, `DATA_DISCONTINUITY`, underrun/overrun.

## Güvenlik / gerçek zamanlı sınırlar
Callback'lerde allocation, kilit, log, sistem çağrısı yok ([CLAUDE.md](../../CLAUDE.md)). Debug'da `assert_no_alloc`. `unsafe` yalnızca COM sınırında, `// SAFETY:` ile. Cihaz adları kişisel veri sayılır: loglanmaz, ağa gönderilmez.

## Testler ve ölçüm yöntemi
- CI: sahte cihazla uçtan uca örnek bütünlüğü; kayma altında halka davranışı; allocation yokluğu.
- Elle (`#[ignore]`): gerçek cihazda 10 dk loopback; click ya da kabloyla gidiş-dönüş gecikmesi; CPU stres altında glitch sayımı.

## Kabul kriterleri
- [ ] Sahte cihaz testleri CI'da geçer.
- [ ] Gerçek cihazda loopback çalışır; 10 dk'da underrun/overrun 0 (boşta sistem) — ortam kaydıyla.
- [ ] Callback'te 0 allocation (`assert_no_alloc` ile kanıt).
- [ ] 44.1 kHz ve stereo bir cihazda biçim doğru bildirilir (elle, varsa).
- [ ] Loopback gidiş-dönüş gecikmesi ölçülüp PERFORMANCE.md'ye girilecek biçimde raporlanır (eşik yok).
- [ ] S6'daki kategori/ducking kararı uygulanmış ve başka bir uygulamanın sesinin kısılmadığı elle doğrulanmış.

## Elle test (gerçek PC; sonuç gelene dek ilgili kabul kriterleri ÇALIŞTIRILMADI)
Önkoşul: Windows 10/11 x64, mikrofon + **kulaklık** (hoparlör değil), depo kökünde PowerShell; Smart App Control yerel ikilileri engelliyorsa koşulamaz (ADR-009 Ek A). Her koşuda donanım, Windows sürümü, ses cihazı modeli ve çıktının `summary.*` satırları kaydedilir. Araç ses kaydetmez; cihaz adını yalnız `--show-names` ile yerel konsola basar.
1. Cihaz testleri: `cargo test -p sv-audio-io --test wasapi_device -- --ignored --nocapture --test-threads=1` (10 dk için önce `$env:SV_T002_SECS="600"`). Beklenen: `overrun_samples=0`, `underruns=0`.
2. Biçimler: `cargo run -p sv-tools --bin loopback -- --mode list`; sonra Windows Ses ayarlarından bir cihazı 44.1 kHz/16 bit/stereo yapıp yinele.
3. 10 dk loopback: `cargo run --release -p sv-tools --bin loopback -- --secs 600 --expect-clean` → çıkış kodu 0 ve `summary.result CLEAN`.
4. Gecikme: kulaklık çıkışını mikrofon girişine kabloyla bağla (ya da hoparlörü mikrofona yaklaştır): `loopback --mode latency --secs 15` (klik algılanmazsa `--threshold-dbfs -55`). `device_path_ms` medyanı raporlanır; tanım: kablo + cihaz tamponu, belirsizlik ± (periyot + poll).
5. Ducking (S6 devri): müzik çalarken `--category communications` ile ve `--no-duck-optout` ile/olmadan; müziğin kısılıp kısılmadığı not edilir.
6. Stres: `loopback --secs 120 --stress-threads <mantıksal çekirdek> --expect-clean`.
7. Cihaz kaybı: loopback koşarken kulaklığı çıkar; ~2 s içinde hata ile çıkmalı (T002-Y3: yanlış alarm gözlemi de not edilir).

## Reviewer checklist
- Callback gövdelerinde gizli allocation (`format!`, `Vec::push`, `Arc::new`), kilit veya log var mı?
- COM başlatma/bırakma ve MMCSS kaydı her çıkış yolunda geri alınıyor mu?
- Akış durdurma temiz mi (thread join, tutamaç sızıntısı)?
- Halka boyutları sınırlı ve gerekçeli mi?

## Geri alma yöntemi
[README](README.md). S6 wasapi-rs'i yetersiz bulduysa aynı trait cpal ile uygulanır (ADR-003 fallback).

## Rapor formatı
[README](README.md).
