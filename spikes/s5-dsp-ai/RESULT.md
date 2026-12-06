# S5 — DSP/AI (T000) — SONUÇ: ÇALIŞTIRILDI (yalnızca GitHub Actions runner'ında)

**Özet:**
- `sonora` 0.3.0 (HPF+NS+AGC2, AEC3 açık/kapalı, iç hız 32k/48k) MSVC'de derlendi; **sıcak yolda 0 allocation** (5500 kararlı frame × 4 yapılandırma × 2 koşu), p99 ≤ 349 µs.
- `nnnoiseless` 0.5.2: kararlı durumda 0 allocation; **yalnızca ilk frame 48 allocation** (tembel başlatma) → gerçek zamanlı yola girmeden önce bir frame ile ısıtılmalı.
- **DeepFilterNet3 tract ile derlendi, yüklendi, 48 kHz çalıştı.** hop 480 (10 ms). libDF formülüyle algoritmik gecikme **1440 örnek = 30 ms; bu, pipeline'ın zaten yaptığı 10 ms hop (frame) tamponlamasına EK gecikmedir — hop tamponlaması dahil sayılırsa toplam 40 ms** (ADR-005'teki 40 ms bu toplamla tutarlı). Çapraz korelasyon da 30 ms buldu, ancak bu formülden bağımsız bir doğrulama değildir (aşağıya bakın). RTF 0.070–0.080, p99 1.2 ms (runner). **Ancak her hop'ta tam 2132 heap allocation** yapıyor → CLAUDE.md "sıcak yolda allocation yok" kuralıyla bugünkü haliyle uyumsuz.
- ADR-005 ölçütü (p99 < frame periyodunun %50'si = 5 ms) runner'da üç motor için de sağlandı. Bu **PC-A/PC-B kabul ölçümü değildir.**
- Hiçbir sonuç ADR-005'i geçersiz kılmıyor; iki düzeltme ve bir entegrasyon kısıtı öneriliyor (aşağıda).

## Ortam
| Kalem | Run 1 (47702753767, commit 6789f26) | Run 2 (47704311245, commit 748a52e) |
|---|---|---|
| Donanım | **GitHub-hosted `windows-latest` runner, paylaşımlı vCPU — PC-A/PC-B DEĞİL** | aynı tür |
| CPU | AMD EPYC 7763, 1 çekirdek / 2 mantıksal, 2445 MHz | AMD EPYC 9V74, 1 çekirdek / 2 mantıksal, 2596 MHz |
| RAM / OS | 8 GiB / Windows Server 2025 Datacenter 10.0.26100 (imaj win25-vs2026 20261129.326.1) | aynı |
| Rust | rustc 1.100.1, cargo 1.100.1 | aynı |
| Derleme+test süresi | 655 s (soğuk önbellek) | 21 s (önbellekli) |
| PC-A | **ÇALIŞTIRILAMADI** (Smart App Control, `os error 4551`) | |
| PC-B | **ÇALIŞTIRILAMADI** (erişim yok) | |

Komutlar (CI, `spikes/s5-dsp-ai`): `cargo test --release --locked` (6/6 geçti, iki koşuda da), `cargo run --release --locked -- results`. Ham çıktı: artifact `s5-results` (`s5_report.txt`, `s5_frames.csv` frame başına ns + allocation, `env.txt`, `test.txt`). Run 1'in CSV'sinde DFN satırlarının motor adı virgül içerdiği için sütunlar kaydı; run 2'de düzeltildi (rapor özetleri kod içinde hesaplandığından etkilenmedi).

**Yöntem:** 48 kHz mono, 60 s = 6000 × 10 ms frame. Girdi **sentetiktir, konuşma DEĞİLDİR**: `speech_like` (kaynak-filtre taklidi, aktif −23 dBFS) + pembe gürültü −35 dBFS; AEC için uzak uç (ayrı speech_like) 60 ms gecikmeli, 0.3 kazançla eklendi. Süre: her işlem çağrısı etrafında `Instant`. Allocation: sayan global allocator, yalnızca çağıran thread'in `alloc/alloc_zeroed/realloc` sayısı (frees sayılmaz). Isınma = ilk 500 frame (5 s); "kararlı" = kalan 5500. Tek thread. Bellek: `K32GetProcessMemoryInfo` + allocator'ın canlı/tepe heap sayacı.

## Derlenebilirlik ve sürümler (donanımdan bağımsız, bağlayıcı)
| Crate | Sürüm | Lisans | Sonuç |
|---|---|---|---|
| `sonora` (+ `sonora-aec3/agc2/ns/fft/simd/common-audio`) | 0.3.0 | BSD-3-Clause | derlendi, çalıştı |
| `nnnoiseless` (`default-features = false`) | 0.5.2 | BSD-3-Clause | derlendi, çalıştı |
| `deep_filter` (libDF, lib adı `df`) | 0.5.7-pre, git rev `7b14b895fe7fc42cab72b4a4c1e49c982bd6404b` | MIT/Apache-2.0 (kod); DFN3 ağırlıkları repo içinde `models/DeepFilterNet3_onnx.tar.gz`, `include_bytes!` ile gömülü | derlendi, yüklendi, çalıştı |
| `tract-core/onnx/pulse/hir` (+ linalg/data/nnef/opl) | **=0.21.4** | MIT/Apache-2.0 | derlendi (tract-linalg MSVC'de ml64 ile) |
| `ndarray` | =0.15.6 | MIT/Apache-2.0 | |

**Sapma (gerekli):** `^0.21.4` bugün tract 0.21.20'ye çözülüyordu; 0.21.20 ndarray 0.16'ya geçtiği için libDF'in ndarray 0.15 kullanımıyla tip uyuşmazlığı beklenir. tract, DeepFilterNet'in kendi `Cargo.lock`'undaki 0.21.4'e `=` ile sabitlendi ve libDF'in genel API'si için `ndarray =0.15.6` doğrudan eklendi. 0.21.20 ile derleme denenmedi (CI bütçesi).

## Run 3 (47707999138, commit 1d95af6) — inceleme düzeltmeleri sonrası
- `cargo fmt --all -- --check` ve `cargo clippy --release --all-targets --locked -- -D warnings` S5'te GEÇTİ; test 6/6; ölçüm koşusu exit 0. CPU: AMD EPYC 9V74 (runner).
- Sayılar run 1–2 ile tutarlı: sonora 4 yapılandırma p99 62.9–166.4 µs, 0 allocation; nnnoiseless p99 75.1 µs, yalnız frame 0'da allocation; DFN3 medyan 582.2 / p99 997.6 / maks 4904.1 µs, RTF 0.061, **2132 allocation/hop (min=maks)**, yükleme 393 ms, gecikme 1440 örnek.
- Süreç thread sayısı: başlangıç 2 → DFN3 öncesi 3 → DFN3 yükleme/işleme sonrası 3.
## Ölçümler — kararlı durum (5500 frame), µs (**runner; PC-A/PC-B DEĞİL**)
| Motor | Run | medyan | p99 | maks | RTF | alloc/frame (kararlı) | ısınma allocation | ADR-005 (p99 < 5000 µs) |
|---|---|---|---|---|---|---|---|---|
| sonora HPF+NS+AGC2, iç 32k | 1 / 2 | 60.3 / 48.5 | 89.0 / 128.3 | 318.7 / 7673.1 | 0.0063 / 0.0058 | 0 / 0 | 0 / 0 | PASS / PASS |
| sonora HPF+NS+AGC2, iç 48k | 1 / 2 | 46.9 / 38.6 | 84.8 / 90.7 | 642.0 / 657.4 | 0.0051 / 0.0043 | 0 / 0 | 0 / 0 | PASS / PASS |
| sonora HPF+AEC3+NS+AGC2, iç 32k (render+capture) | 1 / 2 | 123.7 / 106.0 | 213.8 / 348.5 | 445.9 / 37418.6 | 0.0126 / 0.0126 | 0 / 0 | 0 / 0 | PASS / PASS |
| sonora HPF+AEC3+NS+AGC2, iç 48k (render+capture) | 1 / 2 | 103.5 / 103.9 | 187.4 / 197.9 | 394.0 / 2000.0 | 0.0106 / 0.0104 | 0 / 0 | 0 / 0 | PASS / PASS |
| nnnoiseless (480 örnek) | 1 / 2 | 52.9 / 45.9 | 94.8 / 106.9 | 584.2 / 3010.9 | 0.0058 / 0.0053 | 0 / 0 | 48 (yalnız frame 0) | PASS / PASS |
| DeepFilterNet3 (hop 480) | 1 / 2 | 764.1 / 609.2 | 1218.5 / 1198.6 | 2497.7 / 37702.4 | 0.0796 / 0.0698 | **2132 / 2132** (her frame, min=maks) | 1 066 021 | PASS / PASS |

Maks değerlerindeki 7–37 ms tekil sıçramalar paylaşımlı runner kesintileridir (aynı koşuda diğer motorlarda da görülüyor); PC'lerde ölçülmeden yorumlanmamalı.

Isınma (ilk 5 frame, µs): sonora 32k 310/104/101…, AEC3 32k 234/121/105…, nnnoiseless 403/57/53…, DFN3 1784/1050/1087/916/798 (run 1). İlk frame 2–5 kat pahalı; sonra kararlı.

Başlatma: sonora 158–1130 µs (102–2410 allocation, AEC3 ile daha çok); nnnoiseless 66–75 µs (10 allocation).

sonora AEC3 sağlama (sentetik, sürekli yakın uç + gürültü = sürekli çift konuşma): ERLE 4.79 dB, ERL 17.6–18.2 dB, gecikme tahmini 56 ms (gerçek 60 ms). Kalite değerlendirmesi değildir.

## DeepFilterNet3 ayrıntı (iki koşuda aynı)
| Kalem | Değer |
|---|---|
| Yükleme | `DfParams::default` (gömülü tar.gz açma) 42.6–43.3 ms + `DfTract::new` (ONNX ayrıştırma/optimizasyon) 445.6–448.8 ms = **488–492 ms**; 1 485 563 allocation |
| Bellek | yükleme sırasında heap tepe +20.2–20.8 MiB; working set 52.6 → 77.5–78.1 MiB (tepe 86.4–87.2) yükleme sonrası, işleme sonrası 89.5–90.3 MiB; private 72.4–72.5 MiB; işleme sırasında heap tepe +0.40 MiB |
| Model | sr=48000, fft_size=960, hop_size=480 (10 ms), lookahead=2 (conv=2, df=2), nb_erb=32, nb_df=96, df_order=5 |
| Bildirilen algoritmik gecikme | (fft−hop) + lookahead·hop = 480 + 960 = **1440 örnek = 30.00 ms** (libDF `enhance_wav` formülü). Bu, girişin 480 örneklik hop'lar hâlinde toplanmasından (10 ms) **sonra** eklenen gecikmedir; mikrofondan çıkışa uçtan uca katkı hop tamponlamasıyla birlikte **40 ms** |
| Ölçülen gecikme | çıktı dizisi ile temiz yakın uç arası çapraz korelasyon (10–13 s, 0–100 ms aranır): **1440 örnek = 30.00 ms**, normalize korelasyon 0.990. Not: ölçüm, giriş ve çıkış dizilerini aynı örnek indeksinde hizalar; her `process` çağrısı tam bir hop alıp tam bir hop döndürdüğü için hop tamponlamasının 10 ms'si bu ölçümde **görünmez**. Ayrıca hop-hizalı bir gecikmeyi ölçtüğü için formülden bağımsız doğrulama sayılmaz; yalnızca kütüphanenin formülüyle tutarlılığını gösterir |
| 48 kHz çıkış | Model sr 48000, çıkış örnek sayısı girişe eşit. Kaba HF/toplam enerji oranı (3. fark yüksek geçiren): temiz −24.8 dB, gürültülü giriş −6.5 dB, DFN3 çıkışı −41.2 dB → üst bant güçlü bastırılıyor; sentetik sinyalde tam bant korunumu **DOĞRULANMADI** (gerçek konuşma ile T008) |
| Çalıştırma parametresi | `RuntimeParams::default_with_ch(1).with_thresholds(-15, 35, 35)` (libDF CLI varsayılanları), post-filter kapalı, attenuation limiti yok |

## Karar kuralı sonucu
"DFN3 tract'te yüklenmezse `ort` denenir": **DFN3 tract'te yüklendi ve çalıştı → `ort` denemesi gerekmedi.**
ADR-005 ölçütü p99 < frame periyodunun %50'si: runner'da sonora (4 yapılandırma), nnnoiseless ve DFN3 için GEÇTİ — **runner donanımı; PC-A ve PC-B satırları ÇALIŞTIRILAMADI.**

## ADR-005 değişiklik önerileri (Fable karar verir)
1. DFN3 gecikme satırı netleştirilmeli: **algoritmik 30 ms (STFT 960/480 + 2 hop lookahead) + 10 ms hop tamponlaması = uçtan uca 40 ms katkı.** ADR'deki 40 ms toplam olarak doğru; gecikme bütçesinde 10 ms hop tamponu ayrıca sayılıyorsa DFN3 payı 30 ms'dir. Gerçek uçtan uca değer (ses kartı dahil) T008'de loopback ile ölçülmeli.
2. **DFN3 (libDF + tract 0.21.4) her 10 ms hop'ta 2132 heap allocation yapıyor.** Gerçek zamanlı kurala uyması için seçenekler T008'de değerlendirilmeli: (a) AI işlemini ses callback'i/pipeline thread'i dışında, kendi thread'inde SPSC ile çalıştırmak (ek ~10 ms tampon gecikmesi), (b) allocation'sız bir çıkarım yolu (tract'te önceden ayrılmış durum / başka motor), (c) DFN3'ü adaydan düşürmek. "Sert ölçüt (3) tract'te çalışır" ölçütüne "sıcak yolda allocation yok ya da izole thread" eklenmesi önerilir.
3. tract sürümü `=0.21.4`'e ve ndarray 0.15'e sabitlenmeli (libDF uyumluluğu); 0.21.x içinde semver kırılması var. Bu, eski bir tract'e bağımlılık riski demektir (bakım/güvenlik takibi).
4. nnnoiseless ilk `process_frame` çağrısında 48 allocation yapıyor → başlatmada bir boş frame ile ısıtma zorunlu. sonora için kararlı durumda 0 allocation gözlendi (AEC3 dahil); başlatma allocation'ları gerçek zamanlı yol dışında kalmalı.

## Riskler / açık kalanlar
- Tüm sinyaller sentetik; NS/AEC/DFN kalite yorumu yapılmadı (T008 bake-off gerçek konuşma ister).
- Süreler paylaşımlı 1 çekirdekli runner'da; PC-A/PC-B değerleri yok. DFN3'ün RTF'i (~0.07–0.08) PC'lerde farklı olacaktır.
- Allocation sayımı yalnızca çağıran thread'i kapsar. Süreç thread sayısı (Toolhelp32, run 3): başlangıçta 2, sonora+nnnoiseless ölçümlerinden sonra 3, DFN3 yükleme ve işleme boyunca 3 (değişmedi). Aradaki +1 thread'in kaynağı (sonora/nnnoiseless mi, Windows thread pool işçisi mi) belirlenmedi; DFN3/tract ek thread açmadı. Başka bir thread'de iş yapılmış olsaydı onun allocation'ları sayılmazdı.
- DeepFilterNet repo'su 2024-10'dan beri hareketsiz; tract 0.21.4 eski.
