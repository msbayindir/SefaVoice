# S6 — Windows ses G/Ç (wasapi 0.28 / cpal 0.18) — sonuç

**Durum: DERLENDİ ve birim testleri geçti (yalnızca CI); hiçbir ses ölçümü yapılmadı.** GitHub-hosted runner'da
**etkin ses uç noktası yok** (yakalama 0, çalma 0; `0x80070490 Element not found`), bu yüzden matrix/jitter akış açamadı.
PC-A'da SAC (`os error 4551`) nedeniyle yerelde hiçbir şey çalıştırılmadı.
**Karar kuralı (wasapi-rs birincil kalır mı; kategori ve ducking varsayılanı): sonuçsuz.** ADR-003'ü geçersiz kılan bulgu yok.

## Ortam (CI)
GitHub-hosted windows-latest runner (PC-A değil). Tüm koşularda ortak (her koşunun `env.txt` artifact'ından): Windows
Server 2025 Datacenter 10.0.26100 (build 26100), 1 çekirdek / 2 mantıksal işlemci, 8 584 425 472 bayt RAM, Hyper-V
"Virtual Machine". `Audiosrv` ve `AudioEndpointBuilder` servisleri Running/Automatic; `Win32_SoundDevice` boş.
rustc 1.100.1. Ses servisi/sanal sürücü kurulmadı, sistem ayarı değiştirilmedi. **CPU koşuya göre değişti:**

| Koşu | CPU | S6 sonucu |
|---|---|---|
| 47702910092 | Intel Xeon Platinum 8573C | build/test/clippy; probe/matrix/jitter uç yok |
| 47704525053 | AMD EPYC 7763 64-Core | aynı |
| 47704988165 | AMD EPYC 9V74 80-Core | aynı |
| 47705444845 | AMD EPYC 9V74 80-Core | aynı (aşağıdaki çıktıların kaynağı) |
| 47706044205 | AMD EPYC 9V74 80-Core | aynı |

Ses ölçümü olmadığından CPU farkı S6 sonucunu etkilemiyor. İş akışı: `.github/workflows/spikes-win.yml`.

## Gerçek sürümler (Cargo.lock)
wasapi 0.28.0, cpal 0.18.2, windows 0.62.2 (wasapi ve cpal ile tek kopya), windows-core 0.62.2, dasp_sample 0.11.0.

## Derleme düzeltmeleri (önceki tur kodu hiç derlenmemişti)
- `Mmcss` `windows::Win32::Foundation::HANDLE` tutuyordu; `HANDLE` (`*mut c_void`) `Send` değil → cpal callback
  durumu (`Send + 'static` gerekir) derlenmezdi. Tanıtıcı ham `isize` olarak saklanıyor, `Drop`'ta geri çevriliyor.
- `f32::from_sample` için `cpal::Sample` trait'i içe aktarıldı (yalnızca `FromSample` vardı).
- Birim testleri yanlıştı: histogram testi 100 kovalı histogramda 10 ms'yi taşmaya yazıyordu (kova sayısı 1000);
  klik dedektörü testi Hann pencereli klikte eşiğin ilk 10 örnekte aşılacağını varsayıyordu (gerçek: 28. örnek; test
  artık beklenen indeksi dalga biçiminden hesaplıyor).
- clippy için döngüler yineleyiciye çevrildi; `probe` artık etkin uç sayısını ve varsayılan cihaz hatasını yazıyor;
  `jitter`/`loopback-latency`/`ducking-test` akış açılamazsa çıkış kodu 1 (önceden sıfır dolu rapor + exit 0).

## Bağlayıcı hedefler (CI)
| Hedef | Durum | Kanıt |
|---|---|---|
| `cargo fmt --all -- --check` | GEÇTİ | koşu 47705444845 |
| `cargo build --release --locked` | GEÇTİ | aynı koşu |
| `cargo test --release --locked` | GEÇTİ — 4/4 (`hist_percentiles`, `detector_finds_onset_and_holds_off`, `detector_ignores_below_threshold`, `dbfs_roundtrip`) | `test result: ok. 4 passed` |
| `cargo clippy --release --all-targets --locked -- -D warnings` | GEÇTİ (uyarı yok) | `s6-clippy.txt` |

## Runner'da denenenler (sanal/CI ortamı, kabul ölçümü DEĞİL) — çıktı aynen
`probe` (exit 0):
```
== Capture: active endpoints=0; default console device: NONE hr=0x80070490 (Element not found.)
== Capture: default communications device: NONE hr=0x80070490 (Element not found.)
== Render: active endpoints=0; default console device: NONE hr=0x80070490 (Element not found.)
== Render: default communications device: NONE hr=0x80070490 (Element not found.)
cpal host: Wasapi
no default input device
no default output device
```
`matrix --ac3`: 24 satırın tümü `FAIL ... get_default_device(...) : hr=0x80070490 (Element not found.)`; IAudioClient3 bölümü de aynı.
`jitter --backend wasapi --secs 10` (ve `--ac3`): `[capture] OPEN FAILED ... 0x80070490`, `[render] OPEN FAILED ... 0x80070490`, exit 1.
`jitter --backend cpal --secs 10`: `ERROR: no default input device`, exit 1.
Sonuç: COM başlatma (`CoInitializeEx hr=0x0`), cihaz numaralandırma ve hata yolları çalışıyor; akış, MMCSS, jitter,
glitch, allocation sayacı, `SetClientProperties`, `SetDuckingPreference`, IAudioClient3 çalışma zamanında **sınanmadı**.

## Kabul / karar kuralı
| Ölçüt | Durum |
|---|---|
| Derlenir, testler ve clippy geçer | **GEÇTİ** (CI) |
| wasapi & cpal capture+render açılır, biçim/periyot/tampon | ÇALIŞTIRILAMADI (runner'da uç yok; PC-A SAC) |
| IAudioClient3 erişilebilirliği | Kaynakta VAR (wasapi), YOK (cpal); çalışma zamanı ÇALIŞTIRILAMADI |
| MMCSS kaydı | ÇALIŞTIRILAMADI |
| Jitter histogramı, glitch sayaçları, ses thread'inde allocation | ÇALIŞTIRILAMADI |
| Kategori × RAW matrisi, `GetStreamLatency` | ÇALIŞTIRILAMADI (matris kodu runner'da hata yolunda çalıştı) |
| `SetDuckingPreference` dönüş kodu | ÇALIŞTIRILAMADI |
| Fiziksel loopback gecikmesi | ÇALIŞTIRILAMADI — elle |
| Ducking kulakla | ÇALIŞTIRILAMADI — elle |
| **Karar kuralı** | **Sonuçsuz.** Kaynak okuması wasapi lehine (kategori/RAW/IAudioClient3/ducking yalnızca wasapi'de). |

## Kaynak okumasıyla doğrulanan (ölçüm DEĞİL)
| Soru | wasapi 0.28.0 | cpal 0.18.2 (WASAPI host) |
|---|---|---|
| Event-driven shared mode | Var (`StreamMode::EventsShared`, `set_get_eventhandle`, `Handle::wait_for_event`) | Var |
| Akış kategorisi / RAW (`IAudioClient2::SetClientProperties`) | Var: `AudioClient::set_properties(AudioClientProperties::new().set_category(..).set_option(StreamOption::Raw))` | **Yok** |
| IAudioClient3 düşük periyot | **Var**: `get_shared_mode_engine_period`, `get_current_shared_mode_engine_period`, `initialize_shared_audio_stream` | **Yok** |
| `GetStreamLatency` | Var: `get_stream_latency()` | İçeride okunuyor |
| `SetDuckingPreference` | Var: `AudioSessionControl::set_ducking_preference(bool)` (`IAudioSessionControl2`) | **Yok** |
| MMCSS | **Yok**: uygulama `AvSetMmThreadCharacteristicsW` çağırmalı | `realtime` feature'ı ile `audio_thread_priority` |
| Yakalama sürekliliği | `BufferInfo.flags.data_discontinuity`, `index`, `timestamp` (QPC 100 ns) | `DATA_DISCONTINUITY` → `ErrorKind::Xrun` |
| Paket okuma | `read_from_device(&mut [u8])` allocation yapmaz; `read_from_device_to_deque` büyüyebilir | — |
| Varsayılan cihaz | `get_default_device_for_role` akışı uca bağlar (varsayılan değişince takip etmez); takip için `AudioClient::new_default_device_client` | — |

## ÇALIŞTIRILAMADI — elle (PC-A'da SAC kararı sonrası, ya da PC-B'de)
Derleme: `$env:CARGO_TARGET_DIR = "$env:LOCALAPPDATA\SefaVoice-build\s6"; cd spikes\s6-audio-io; cargo build --release --locked; cargo test --release --locked`.
Exe: `$env:CARGO_TARGET_DIR\release\s6-audio-io.exe`. Mikrofon verisi diske yazılmaz; yalnızca sayısal özet basılır.

| Komut | Ne ölçer | Ses çalar mı |
|---|---|---|
| `probe` | Cihaz türü (bus/enumerator, form factor, RAW desteği; **ad yazmaz**, `--names` yalnızca yerel), mix format, `GetDevicePeriod`, `GetSharedModeEnginePeriod`, varsayılan konsol = iletişim mi; cpal varsayılanları | Hayır |
| `matrix --ac3` | {Capture,Render} × {Console,Communications} × {SetClientProperties yok, Other, Communications} × {RAW}: açılıyor mu, HRESULT, `GetStreamLatency`, tampon, 300 ms'de olay, yakalama tepe seviyesi, `SetDuckingPreference(TRUE)`; IAudioClient3 min periyot + gerçek olay periyodu | Hayır (sessizlik) |
| `jitter --backend wasapi --secs 60` | MMCSS "Pro Audio" ile callback aralığı histogramı (50 µs), p50/p99/p99.9/max, >1.5×/>2× nominal, discontinuity, index boşluğu, underrun, iş süresi, ses thread'inde allocation | Hayır |
| `jitter --backend wasapi --secs 60 --ac3` | Aynısı, IAudioClient3 en düşük periyot | Hayır |
| `jitter --backend cpal --secs 60` | Aynı metrikler cpal ile | Hayır |
| `loopback-latency --backend wasapi\|cpal` | Aşağıya bakın | Evet, −30 dBFS klik |
| `ducking-test` | Aşağıya bakın | Hayır (sessizlik) |

**Fiziksel mikrofon→kulaklık gecikmesi**
1. Kablo yöntemi (önerilen): ses kartı çıkışını 3,5 mm kabloyla mikrofon/hat girişine bağlayın; ya da hoparlörü açıp mikrofonu hoparlöre 10–20 cm yaklaştırın (kulaklıkla çalışmaz).
2. `s6-audio-io.exe loopback-latency --backend wasapi --secs 10` (500 ms'de bir 2 ms, −30 dBFS klik).
3. `paired=0` ise eşiği düşürün: `--threshold-dbfs -55`; hâlâ yoksa ve kablo kullanıyorsanız: `--level-dbfs -20 --allow-louder` (kulaklığı çıkarın).
4. Aynısını `--backend cpal` ve `--backend wasapi --ac3` ile tekrarlayın.
5. Kaydedin: `A` (uygulama yazma→okuma) ve `B` (mikrofon örneği QPC − planlanan çalma QPC) min/medyan/max; cihaz türü (USB/analog/BT), yöntem (kablo/akustik).

**Ducking (kulakla)**
1. Başka bir uygulamada müzik çalın. Windows "İletişim" sekmesindeki ayara dokunmayın (okuma serbest).
2. `s6-audio-io.exe ducking-test --secs 15` → müzik kısıldı mı? (Communications rolü+kategori, `SetDuckingPreference(TRUE)`)
3. `s6-audio-io.exe ducking-test --secs 15 --pref default` → kısıldı mı?
4. `--category other` ile tekrar.
5. Dört gözlemi tabloya yazın.

## Ürün için (spike kodundan taşınmaması gerekenler)
- **cpal yolunda ilk callback'te tek seferlik kilit + `format!` + MMCSS kaydı var** (`src/cpal_io.rs`: ilk çağrıda
  `AvSetMmThreadCharacteristicsW`, `mmcss_log.lock()` ve `format!`). Tek seferlik olsa da sıcak yolda kilit/allocation/
  sistem çağrısıdır ve ürün kuralını ihlal eder. Üründe MMCSS kaydı ve günlük metni ses thread'i başlatılırken, callback
  dışında yapılmalı (wasapi yolunda olduğu gibi akış thread'inin başında); cpal ile bu mümkün değilse cpal `realtime`
  feature'ı/`audio_thread_priority` ya da wasapi-rs yolu kullanılmalı.
- **`Mmcss` ham `isize` tuttuğu için `Send`.** Bu, cpal callback durumunun `Send` gereksinimini karşılamak için yapıldı;
  ama MMCSS tanıtıcısı kaydı yapan thread'e aittir ve `AvRevertMmThreadCharacteristics` aynı thread'de çağrılmalıdır.
  Spike'ta `Drop` callback durumu ile aynı (cpal ses) thread'inde çalıştığı varsayılıyor; bu tür sistemiyle garanti
  edilmiyor. Üründe `!Send` sarmalayıcı (ör. `PhantomData<*const ()>`) ya da kayıt/geri alma işlemini aynı thread
  kapsamına bağlayan bir yapı (thread gövdesinde guard) gerekir.

## ADR-003 değişiklik önerileri
Yok (ölçüm yok). Not: ADR-003'teki "SetDuckingPreference API sayfası doğrulanmadı" maddesi kaynak açısından kapandı
(crate'te sarılı); dönüş kodu ve kulakla etkisi hâlâ ölçülmedi.
