# ADR-005 DSP ve AI gürültü bastırma

- **Durum:** Kabul edildi (plan aşaması). Uygulamayla **doğrulanmadı**; aşağıdaki doğrulama adımları sonucu değiştirebilir.
- **Tarih:** 2026-12-06
- **Karar veren:** Fable (baş mimar); bağımsız denetim kaydı: [../REVIEW.md](../REVIEW.md)
- **İlgili görevler:** T000, T008

## Bağlam
Ürün gereksinimleri ve araştırma kanıtı: [../PLAN.md](../PLAN.md) §0 ve [../RESEARCH.md](../RESEARCH.md).

## Karar, gerekçe, alternatifler ve fallback
- **Klasik zincir: `sonora` 0.3** (WebRTC APM saf Rust portu; AEC3, NS, AGC2, HPF; BSD-3; Windows CI'da). Risk: 2026-02'den beri var, tek bakımcı, "AI destekli" port. Fallback: `nnnoiseless` (NS), AEC'siz; son çare C++ `webrtc-audio-processing`.
- **Giden (sıra hipotez, A/B ile kesinleşir):** DC/HPF → (AEC3) → tek NS motoru → AGC2 → limiter → Opus. **Gelen:** jitter buffer → decode/FEC/PLC → (isteğe bağlı hafif işlem, varsayılan kapalı) → limiter → resample.
- **AEC referansı:** render thread'inde, cihaza yazıldığı noktada zaman damgasıyla alınır, SPSC ile TX'e gider; gecikme `IAudioClock`/akış gecikmesinden AEC3'e bildirilir. Varsayılan: **AEC kapalı + "hoparlör kullanıyorum" anahtarı** (hipotez). Hoparlörde oyun sesinin yankısı sistem loopback referansı ister — MVP dışı.
- **Kipler:** `Ham` / `Hafif` (sonora NS veya nnnoiseless) / `Yüksek (AI)`. **Bake-off'a kadar varsayılan `Hafif`.**
- **AI adayı T008 bake-off'unda seçilir. Sert ölçütler:** (1) **48 kHz tam bant çıkış** (16 kHz modeller ancak yalnızca alt bandı işleyen bant-bölme şemasıyla aday olur); (2) kod **ve ağırlık** lisansı açıkça dağıtıma uygun; (3) tract'te çalışır; (4) iki PC'de de deadline içinde.

| Aday | Ağırlık lisansı | Algoritmik gecikme | Not |
|---|---|---|---|
| DeepFilterNet3 (48 kHz) | MIT/Apache (**doğrulandı**) | **40 ms** | Yayınlanan RTF 0.19 (i5-8250U); repo 2024-10'dan beri hareketsiz; git bağımlılığı `rev` ile sabitlenir |
| FastEnhancer (48 kHz) | **Belirtilmemiş → netleşmeden dağıtılamaz** | ~10.7 ms hop | |
| GTCRN | Ayrıca belirtilmemiş | belirtilmemiş | 16 kHz olasılığı; bant-bölme gerekir |
| DPDFNet | Apache (HF kartı) | ~20 ms | Ağır; 16 kHz'de değerlendirilmiş |

- DFN3'ün 40 ms'si gecikme bütçesini zorlar; "varsayılan DFN3" hipotezi kabul edilmedi, ölçüme bırakıldı. Farklı veri kümelerindeki puanlar eşdeğer sayılmaz.
- Çift bastırma: gönderen NS uyguladıysa (kontrol kanalı bayrağı) alıcıda AI çalışmaz.
- **Çıkarım: `tract`** (saf Rust). `ort` fallback'i yalnızca statik bağlanabiliyorsa; `default-features = false` (derleme zamanı ikili indirme yok).
- **Model bütünlüğü:** her model dosyasının SHA-256'sı ikiliye gömülür; uyuşmazlıkta yüklenmez, `Hafif`e düşülür; boyut sınırı.
- **Deadline koruması:** NS frame süresi p99 bütçeyi aşarsa histerezisle `Hafif`e düş, UI'da bildir.

## Doğrulama
T000/S5: sonora ve DFN3'ün tract'te gerçek zamanlı çalışması. T008: bake-off (sert ölçütler ve geçme kuralı TEST_PLAN'da), AEC açık/kapalı A/B, zincir sırası A/B, deadline fallback testi, model özeti testi.

## Değişiklik kaydı
- 2026-12-06: İlk sürüm (plan revizyon 4).
- 2026-12-07: T000 S5 sonucu işlendi (aşağıdaki ek).

## Ek A — T000 S5 sonucu (2026-12-07)
Kanıt: `spikes/s5-dsp-ai/RESULT.md` (dal `t000/dsp`), CI koşuları 47702753767 ve 47704311245; bağımsız inceleme: KRİTİK/YÜKSEK yok. **Sinyaller sentetik; süreler paylaşımlı runner (1 çekirdek/2 mantıksal EPYC) ölçümüdür, PC-A/PC-B kabul ölçümü değildir.**

- **sonora 0.3.0** (NS+AGC2, ±AEC3; iç 32k/48k) 48 kHz mono 10 ms'de çalışıyor; kararlı durumda **0 allocation** (çağıran thread; 4 yapılandırma × 5500 frame × 2 koşu). Runner'da medyan 39–124 µs, p99 85–349 µs. → `Hafif` kipinin birincil motoru olarak **korunur**.
- **nnnoiseless 0.5.2:** yalnızca ilk frame'de 48 allocation → başlatmada bir frame ile ısıtılır. Fallback olarak geçerli.
- **DeepFilterNet3** (git rev `7b14b895fe7fc42cab72b4a4c1e49c982bd6404b`, tract): derleniyor, ağırlıklar `include_bytes!` ile gömülü (ek indirme yok), yükleme ≈ 0.49 s, runner'da medyan 0.6–0.8 ms / p99 ≈ 1.2 ms / RTF ≈ 0.07–0.08. Ancak:
  - **Her 10 ms hop'ta 2132 heap allocation** (5500/5500 frame). Gerçek zamanlı kuralla **bugünkü haliyle uyuşmaz.**
  - Gecikme: 1440 örnek = **30 ms, 10 ms hop tamponlamasına ek** algoritmik gecikme (hop dahil 40 ms; tablodaki 40 ms bu tanımla doğrudur). Çapraz korelasyon ölçümü hop hizalıdır, formülden bağımsız doğrulama değildir.
  - 48 kHz tam bant korunumu **DOĞRULANMADI** (sentetik sinyalde üst bant güçlü bastırıldı) → T008'de gerçek konuşmayla.
- **Sert ölçütlere eklendi (5):** aday, TX sıcak yolunda allocation yapmaz **ya da** TX thread'inden SPSC ile beslenen, kendi thread'inde çalışan izole bir aşamada koşar; izole aşamanın eklediği gecikme ve deadline kaçırmada `Hafif`e düşme davranışı bake-off'ta ölçülür. DFN3 ancak bu izole biçimde aday kalır.
- **Sabitleme:** DFN3 için tract `=0.21.4` ve ndarray `=0.15.6` (DeepFilterNet'in kendi lock'undaki sürümler). tract 0.21.20'nin uyumsuz olduğu **çıkarımdır, denenmedi.** Eski tract'e bağlılık + 2024-10'dan beri hareketsiz repo, DFN3 riskini büyütür.
- Varsayılan kip **`Hafif` olarak kalır**; AI kipi T008 bake-off'una bağlıdır.

## Ek B — tract güvenlik kaydı ve DFN3'ün workspace'ten çıkarılması (2026-12-06)
Kanıt: T001 ilk CI koşusu (`cargo deny check advisories`, `cargo audit`): DFN3 için sabitlenen tract `=0.21.4` zincirinde `tract-nnef` için bilinen güvenlik kaydı (NNEF tensör ayrıştırıcısında tamsayı taşması → model yüklemede sınır dışı okuma) ve bakımsız `paste` / `anymap2` uyarıları.

**Karar:** `deep_filter`, `tract-*` ve yalnız onlar için sabitlenen `ndarray` **T001 workspace'inden tamamen çıkarılır** (`[workspace.dependencies]`, `sv-ai` `dfn3` feature'ı, `Cargo.lock`, `deny.toml` `allow-git`). `deny.toml`'a istisna **yazılmaz**.

Gerekçe: AI kipi isteğe bağlıdır ve hangi modelin gireceği T008 bake-off'unda belirlenecektir; o güne dek `Cargo.lock`'ta bilinen açık taşımanın karşılığı yok. İstisna kalıcılaşma eğilimindedir.

Sonuçları:
- `sv-ai` T001'de boş iskelet olarak kalır (bağımlılıksız).
- T008 bake-off'una **sert ölçüt 6** eklenir: adayın bağımlılık zinciri `cargo deny check` ve `cargo audit`'ten **istisnasız** geçer. DFN3 ancak açığı kapatan bir tract sürümüyle derlenebiliyorsa aday kalır; aksi halde elenir. AI bağımlılıkları T008'de entegratör sırasından yeniden eklenir.
- Ek A'daki "Sabitleme" maddesi (tract `=0.21.4`, ndarray `=0.15.6`) T001 için **geçersizdir**; yalnız T000 spike kaydı olarak kalır (`spikes/` workspace dışıdır ve denetime girmez).

## Ek C — T008 kademe A bulguları (2026-12-12)
- **`nnnoiseless` RT thread'inde kullanılamaz (bugünkü hâliyle):** FFT'leri `easyfft` üzerinden thread-local planlayıcı/tampon kullanır; ilk çerçevedeki ≈48 allocation **her yeni thread'de** yinelenir. Ek A'daki "init'te bir frame ısıt" notu yalnız kuran thread için geçerlidir ve bu yüzden yanlıştır. Karar: `Hafif` kipin motoru **sonora NS**; `nnnoiseless` yalnız değerlendirme aracı/test derlemelerinde. Fallback olarak geri dönecekse yalıtılmış, önceden ısıtılmış işçi thread'inde çalışmalıdır (kademe B kararı).
- **`Ham` kip sabit zincir gecikmesi taşır (≈7 ms, 334 örnek):** kuru yol motor gecikmesi kadar geciktirilir; kip değişimi tık ve zaman kayması üretmez. Kabul edildi (`Ham` varsayılan değil).
- **HPF:** sonora'nın kendi HighPassFilter'ı sayısal sessizlikte yavaşladığı için (ölçüm: 3 µs → 186 µs, bulut makinesi) WebRTC 48 kHz katsayılarıyla proje içi 3 biquad kullanılır; BSD-3 bildirimi `licenses/third-party/` altında.
- **Ölçümler sentetiktir** (bulut makinesi, yapay sinyal); gerçek mikrofonla dinleme ve PC'de süre ölçümü T008-GC.

## Ek D — kademe B sıra kararı güncellemesi (2026-12-14)
Bağlam: ilk gerçek görüşmede (M1 Mac ↔ Windows) `Hafif` temiz duyuldu ama klavye/fare tıkları karşıya geçti. Araştırma: [RESEARCH](../RESEARCH.md) "T008 kademe B araştırması — klavye/fare sesi".

**Karar:**
1. **Önce `Güçlü` (klasik) kip:** sonora NS VeryHigh + RNN-VAD güdümlü aşağı genişletici (taban −20…−30 dB, tut ≈150–300 ms, hızlı açılış; VAD NS girişinde, kazanç NS çıkışında). Ek gecikme 0, yeni kasa yok (`sonora-agc2` zaten kilitte; `sv-dsp`'ye doğrudan bağımlılık entegratör onaylı). Varsayılan **`Hafif` kalır**; `Güçlü` kullanıcının kulakla seçeceği bir seçenektir. Beklenti dürüstçe: yalnız konuşma aralarındaki tıklar.
2. **AI (`Yüksek`) hâlâ ürüne girmez.** *(2026-12-25 notu: bu karar T025 ile aşıldı — kullanıcı isteğiyle `Yüksek` = standart DFN3 (`deep-filter-rt` 0.2.0, tract 0.23) + `Güçlü` kapısı, yalıtılmış işçide, isteğe bağlı; ayrıntı [T025](../tasks/T025-yapay-zeka-gurultu-engelleme.md). Aşağıdaki metin o günkü karardır.)* DFN3-LL umut verici (≈10 ms) ama tek çalıştırıcısı (`sew-noise`) genç ve kanıtsız; önce `spikes/` içinde ölçülür (CPU p99, üst akımla sadakat, ayırma, iki hedefte derleme, `cargo deny`/`audit`). Ölçüt (3) "tract'te çalışır" şöyle okunur: "saf Rust'ta çalışır **ve** üst akım çıktısıyla sadakat testinden geçer". AI kipleri için gecikme tavanı: algoritmik ≤ 10 ms. Harici model dosyası (gömülü SHA-256 + boyut sınırı) kabul edilebilir.
3. WebRTC geçici ses bastırıcısı taşınmaz (tuş kancası ister).

### Ek D — düzeltme (2026-12-14, akşam): `Güçlü` kipte +10 ms ileri bakış

**Karar (entegratör):** `Güçlü` kipin ses yolu 480 örnek (10 ms) geciktirilir; `Ham` ve `Hafif` 334 örnekte kalır. Ek D'deki "sıfır ek gecikme" hedefi `Güçlü` için bırakıldı.

**Gerekçe:** bağımsız inceleme (REVIEW T008B-Y1), sıfır gecikmeli kapının duraklamadan sonraki kelimenin ilk 5–10 ms'sini −24 dB'e indirdiğini ölçtü. Yazarın seçenek ölçümü (bulut VM, yapay sinyal, 40 sn; gerçek konuşma/klavye DEĞİL):

| Seçenek | Kelime başı kaybı | Sessiz aradaki tıkırtı (Hafif'e göre) | Ek gecikme |
|---|---|---|---|
| A: −24 dB taban, ileri bakış yok | çoğu hizalamada 24 dB; ötümsüz/patlamalı başlangıç 24 dB | ≈ 25 dB daha kısık | 0 |
| B: sığ taban (−15 / −12 dB) | 15 / 12 dB | 16 / 13 dB | 0 |
| C: enerjiyle geçici açma (−6 / −10 dB) | 6–10 dB | 7 / 11 dB | 0 |
| F: sıfır gecikme + süreklilik denetimi | ≈ 0 dB | tıkırtıların çoğu sızıyor (17/21) | 0 |
| **G: +480 örnek + süreklilik denetimi** | **≈ 0 dB (ünlü, ötümsüz, patlamalı)** | **≈ 25 dB, sızan yok (0/21)** | **10 ms** |

Sıfır gecikmeli seçeneklerin hepsi kelime başını tıkırtı bastırmayla bire bir takas ediyor. Öncelik sırasında doğal ses gecikmeden önce gelir ve `Güçlü` kullanıcının seçtiği bir kiptir → G.

**Sonuçlar:** `Hafif`↔`Güçlü` geçişinde (kullanıcının elle yaptığı değişiklik) 20 ms'lik geçiş sırasında tek seferlik hafif tarak etkisi ve 10 ms atlama/tekrar kabul edildi; zaman hizalama düzeneği kurulmayacak. Zincirin bildirdiği gecikme kipe göre doğru olmalı (334 / 814). Bilinen sınır: sürekli yüksek gürültüde (pembe −35/−40 dBFS) konuşma algılayıcı "konuşma" durumunda kilitlenebiliyor; kapı açık kalır (ses kesilmez, tıkırtı bastırılmaz). Tüm değerler gerçek dinlemeyle (T008-GC) doğrulanana kadar DOĞRULANMADI.

**Düzeltme notu (2026-12-15):** yukarıdaki tablodaki G satırı ("sızan yok") yalnız −50 dBFS gürültü tabanında geçerlidir. Bağımsız inceleme (REVIEW T008B-Y3) −60/−70 dBFS tabanda tıkırtıların geçici açmadan sızdığını ölçtü. +480 örnek ileri bakış kararı duruyor; geçici açma, tabandan bağımsız süreklilik denetimi ve ara kazançla yeniden ölçülüyor (düzeltme turu 2). Sonuç buraya yazılacak.

**Sonuç (2026-12-15, inceleme 3 ACCEPT):** `Güçlü` = NS VeryHigh + konuşma algılayıcı güdümlü kapı (taban −24 dB) + 480 örnek ileri bakış + tabandan bağımsız süreklilik denetimli **−6 dB** geçici açma (tam açma yalnız algılayıcı onayıyla). Bağımsız ölçüm (yapay sinyal, 7 tohum): sessiz aradaki tek/çift/çınlayan tıklar −50/−60/−70 dBFS tabanda Hafif'e göre ≥ 24 dB kısık; ötümlü kelime başı ≈ 0 dB. **Bilinen sınırlar:** ötümsüz başlangıç −20 dBFS'te ortanca ≈ 6 dB (patlamalıların sessiz odada ~%22'si > 12 dB); gürültüye yakın seviyede ilk 10 ms ≈ 24 dB (algılayıcı onaylayana kadar tam kapalı), 60/28 ms'lik pencerede 15–18 dB (düzeltme 2026-12-15, T008B-O6: önceki metin yalnız pencere değerini veriyordu); soluklu "h" ≈ 12 dB; çok yavaş/kısık başlangıcın ilk 10 ms'si ≈ 24 dB; tıktan ≤ 10 ms sonra gelen ötümsüz başlangıç sık sık kısılır; 20 ms'den uzun konuşma-dışı sesler yalnız ≈ 6–7 dB kısılır; algılayıcının "konuşma" sandığı sesler (nadiren çift tık, 50 ms patlama) geçer; dalgalanan gürültüde duraklamalarda "soluma" olabilir; sürekli yüksek gürültüde kapı açık kalır. Hepsi gerçek dinlemeye (T008-GC) kadar DOĞRULANMADI.

