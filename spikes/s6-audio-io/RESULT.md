# S6 — Windows ses G/Ç (wasapi 0.28 / cpal 0.18) — sonuç

**Durum: BLOCKED — çalıştırılamadı.** Spike kodu yazıldı; derlenemedi, dolayısıyla **hiçbir ses ölçümü yapılmadı**.

## Engel (aynen)
`cargo build --release` (2026-12-06, Rust 1.100.1, `CARGO_TARGET_DIR=%LOCALAPPDATA%\SefaVoice-build\s6`):
```
error: failed to run custom build command for `proc-macro2 v1.0.107`
  could not execute process `...\SefaVoice-build\s6\release\build\proc-macro2\ab557022381891e4\out\build_script_build` (never executed)
  Uygulama Denetimi ilkesi bu dosyayı engelledi. (os error 4551)
```
Aynı hata: `quote`, `thiserror`, `cpal`, `num-traits` build script'leri. İkinci denemede de aynı.

Code Integrity günlüğü (salt okunur): olay 3077/3033/3118 "Smart App Control Block", `build_script_build.exe` "did not meet the Enterprise signing level requirements". `HKLM\SYSTEM\CurrentControlSet\Control\CI\Policy\VerifiedAndReputablePolicyState = 1`, `Get-MpComputerStatus.SmartAppControlState = On`.

Gözlem: önemsiz bir `hello` exe'si (bağımlılıksız) aynı dizinden çalıştı; bağımlılıkların build script'leri engellendi. Aynı günlükte S1/S4 build script'leri ve S5'in son exe'si de engellenmiş görünüyor. Engelleme itibar tabanlı ve öngörülemez. Atlatma denenmedi (güvenlik denetimi).

## Kaynak okumasıyla doğrulanan (ölçüm DEĞİL)
| Soru | wasapi 0.28.0 | cpal 0.18.2 (WASAPI host) |
|---|---|---|
| Event-driven shared mode | Var (`StreamMode::EventsShared`, `set_get_eventhandle`, `Handle::wait_for_event`) | Var (her zaman `AUDCLNT_STREAMFLAGS_EVENTCALLBACK`) |
| Akış kategorisi / RAW (`IAudioClient2::SetClientProperties`) | Var: `AudioClient::set_properties(AudioClientProperties::new().set_category(..).set_option(StreamOption::Raw))` | **Yok** (SetClientProperties çağrılmıyor) |
| IAudioClient3 düşük periyot | **Var**: `get_shared_mode_engine_period`, `get_current_shared_mode_engine_period`, `initialize_shared_audio_stream` (otomatik dönüştürme ve loopback yok) | **Yok** |
| `GetStreamLatency` | Var: `get_stream_latency()` | İçeride okunuyor, yalnızca çıkış zaman damgasına ekleniyor |
| `SetDuckingPreference` | Var: `AudioSessionControl::set_ducking_preference(bool)` (`IAudioSessionControl2`) | **Yok** |
| MMCSS | **Yok**: uygulama `AvSetMmThreadCharacteristicsW` çağırmalı (thread bizde, kolay) | Yok; `realtime` feature'ı `audio_thread_priority` dener, başarısızsa `THREAD_PRIORITY_TIME_CRITICAL` |
| Periyot | `initialize_client` periyot=0 (motor periyodu) | Yorum: "callback period is always GetDevicePeriod()"; `BufferSize` yalnızca halka tampon gecikmesini etkiler |
| Yakalama sürekliliği | `BufferInfo.flags.data_discontinuity`, `index`, `timestamp` (QPC 100 ns) | `DATA_DISCONTINUITY` → `ErrorKind::Xrun` (ilk paket hariç) |
| Sıcak yolda log | `trace!` makroları (logger kurulmazsa maliyet ~0; üründe logger seviyesi kapalı olmalı) | — |
| Paket okuma | `read_from_device(&mut [u8])` allocation yapmaz; `read_from_device_to_deque` büyüyebilir (kullanma) | — |

`IAudioSessionControl2::SetDuckingPreference` API'si crate'te sarılı (ADR-003'teki "bu API sayfası doğrulanmadı" maddesi kaynak açısından kapandı; dönüş kodu **ölçülmedi**).

## Hazır komutlar (engel kalkınca)
Ortam: `$env:CARGO_TARGET_DIR = "$env:LOCALAPPDATA\SefaVoice-build\s6"`; `cd spikes\s6-audio-io`; `cargo build --release`; `cargo test --release` (histogram ve klik dedektörü birim testleri). Exe: `$env:CARGO_TARGET_DIR\release\s6-audio-io.exe`.

| Komut | Ne ölçer | Ses çalar mı |
|---|---|---|
| `probe` | Cihaz türü (bus/enumerator, form factor, RAW desteği; **ad yazmaz**, `--names` yalnızca yerel), mix format, `GetDevicePeriod`, `GetSharedModeEnginePeriod`, varsayılan konsol = iletişim mi; cpal varsayılan yapılandırmaları | Hayır |
| `matrix [--ac3]` | {Capture,Render} × {Console,Communications rolü} × {SetClientProperties yok, Other, Communications} × {RAW kapalı/açık}: açılıyor mu, hata HRESULT'u, `GetStreamLatency`, tampon, 300 ms'de olay sayısı, yakalama tepe seviyesi, `SetDuckingPreference(TRUE)` dönüş kodu. `--ac3`: `InitializeSharedAudioStream(min)` + gerçek olay periyodu | Hayır (render sessizlik) |
| `jitter --backend wasapi --secs 60` | Capture+render ayrı thread, MMCSS "Pro Audio": callback aralığı histogramı (50 µs kova), p50/p99/p99.9/max, >1.5×/>2× nominal sayısı, discontinuity bayrağı, cihaz pozisyon boşluğu, render underrun (uyanışta padding==0), uyanış başına iş süresi, **ses thread'inde allocation sayısı** (sayan global ayırıcı) | Hayır |
| `jitter --backend wasapi --secs 60 --ac3` | Aynısı, IAudioClient3 en düşük periyotla | Hayır |
| `jitter --backend cpal --secs 60` | Aynı metrikler cpal ile (MMCSS cpal thread'inde ilk callback'te) | Hayır |
| `loopback-latency --backend wasapi\|cpal` | Bkz. elle koşu | Evet, −30 dBFS klik |
| `ducking-test` | Bkz. elle koşu | Hayır (sessizlik) |

## Elle koşu talimatı (ÇALIŞTIRILAMADI — elle)
**Fiziksel mikrofon→kulaklık gecikmesi**
1. Kablo yöntemi (önerilen): ses kartı çıkışını 3,5 mm kabloyla mikrofon/hat girişine bağlayın; ya da hoparlörü açıp mikrofonu hoparlöre 10–20 cm yaklaştırın (kulaklıkla çalışmaz).
2. `s6-audio-io.exe loopback-latency --backend wasapi --secs 10` (500 ms'de bir 2 ms, −30 dBFS klik).
3. "paired=0" ise eşiği düşürün: `--threshold-dbfs -55`; hâlâ yoksa ve kablo kullanıyorsanız seviyeyi bilerek artırın: `--level-dbfs -20 --allow-louder` (kulaklığı çıkarın).
4. Aynısını `--backend cpal` ve `--backend wasapi --ac3` ile tekrarlayın.
5. Kaydedin: `A` (uygulama yazma→okuma, passthrough round-trip) ve `B` (mikrofon örneği QPC − planlanan çalma QPC) min/medyan/max; cihaz türü (USB/analog/BT), yöntem (kablo/akustik).

**Ducking (kulakla)**
1. Başka bir uygulamada müzik çalın. Windows "İletişim" sekmesindeki ayara dokunmayın (okuma serbest).
2. `s6-audio-io.exe ducking-test --secs 15` → müzik kısıldı mı? (Communications rolü+kategori, `SetDuckingPreference(TRUE)`)
3. `s6-audio-io.exe ducking-test --secs 15 --pref default` → kısıldı mı?
4. `--category other` ile tekrar.
5. Dört gözlemi tabloya yazın.

## Kabul / karar kuralı
| Ölçüt | Durum |
|---|---|
| wasapi & cpal capture+render açılır, biçim/periyot/tampon | ÇALIŞTIRILAMADI (SAC) |
| IAudioClient3 erişilebilirliği | Kaynakta VAR (wasapi), YOK (cpal); çalışma zamanı ÇALIŞTIRILAMADI |
| MMCSS kaydı | Kod hazır; ÇALIŞTIRILAMADI |
| Jitter histogramı, glitch sayaçları (30–60 s) | ÇALIŞTIRILAMADI |
| Kategori × RAW matrisi, `GetStreamLatency` | ÇALIŞTIRILAMADI |
| `SetDuckingPreference` dönüş kodu | ÇALIŞTIRILAMADI (API kaynakta mevcut) |
| Fiziksel loopback gecikmesi | ÇALIŞTIRILAMADI — elle |
| Ducking kulakla | ÇALIŞTIRILAMADI — elle |
| **Karar kuralı (wasapi-rs birincil kalır mı?)** | **Sonuçsuz (ölçüm yok).** Kaynak okuması wasapi lehine (kategori/RAW/IAudioClient3/ducking yalnızca wasapi'de); ADR-003'ü geçersiz kılan bulgu yok. |
