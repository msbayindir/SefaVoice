# S3 — eframe/egui 0.38 + tray yaşam döngüsü — sonuç

**Durum: KISMEN ÇALIŞTIRILDI (yalnızca CI).** Derleme, birim testleri, clippy ve kısa yaşam döngüsü koşuları
GitHub-hosted `windows-latest` runner'da yapıldı. **PC-A'da hiçbir şey çalıştırılmadı** (Smart App Control,
`os error 4551`). Runner'da GPU yok (`Microsoft Basic Render Driver`, WARP/yazılım); sayılar **kabul ölçümü değildir**.
**Karar kuralı (<%0,2 tek çekirdek + GPU etkinliği yok): sonuçsuz** — gerçek GPU/sürücüyle ölçülmedi.

## ADR-007 için önemli iki bulgu (CI'da gözlendi; PC-A'da doğrulanmalı)
1. **eframe 0.38, SW_HIDE ile (`ViewportCommand::Visible(false)`) gizlenen pencerede uygulamanın repaint isteklerini
   bastırmıyor (küçültmede bastırıyor).** Ölçülen 4/s, spike'ın kendi `request_repaint_after(250 ms)` isteğidir; istek
   yokken (`hidden-quiet`) `ui()` 0. Win32 `IsWindowVisible` = false iken (`win32_windows visible` sayısı yalnızca konsol
   penceresini gösteriyor) hidden modunda `ui()` 4/s çağrıldı ve süreç GPU motoru örneklerinin 6/6'sı > 0 idi. Kaynak:
   eframe 0.38 `ViewportInfo::visible()` yalnızca `minimized`/`occluded`'a bakıyor
   (`egui-0.38.0/src/data/input/viewport_info.rs`), `wgpu_integration.rs:687` ve `glow_integration.rs:687` bunu kullanıyor;
   SW_HIDE görünmez sayılmıyor. Önceki sürümdeki "gizliyken çizim yapılmaz" kaynak okuması **yanlıştı** (yalnızca
   küçültme/örtülme için geçerli).
   **Uygulama tarafı çözüm ölçüldü:** `hidden-quiet` (gizliyken uygulama `request_repaint_after` çağırmaz) → `ui()`=0,
   `logic()`=0, CPU 0 tik, GPU örnekleri 0/6; tray'den geri getirme 100,5 ms'de çalıştı. ADR-007'deki "yalnızca
   görünürken `request_repaint_after(250 ms)`" kuralı **zorunlu** ve uygulama kendi gizli durumunu izlemeli.
2. **glow, OpenGL 2.0+ olmayan ortamda hiç açılmıyor:** `ERROR run_native: egui_glow: OpenGL: egui_glow requires opengl 2.0+.`
   (Hyper-V VM, yalnızca Windows GDI GL 1.1). wgpu aynı makinede DX12 + WARP (`device_type: Cpu`) ile açıldı. Sanal makine,
   RDP oturumu veya temel ekran sürücüsü kullanan bir PC'de glow-only ürün açılmaz. PC-A/PC-B'de gerçek sürücüyle glow
   çalışıp çalışmadığı **ölçülmedi**.

## Ortam (CI)
GitHub-hosted windows-latest runner (PC-A değil). Tüm koşularda ortak (her koşunun `env.txt` artifact'ından): Windows
Server 2025 Datacenter 10.0.26100 (build 26100), 1 çekirdek / 2 mantıksal işlemci, 8 584 425 472 bayt RAM, Hyper-V
"Virtual Machine", ekran Microsoft Hyper-V Video (GPU yok), oturum `UserInteractive=True` SessionId=2 (masaüstü penceresi
ve tray ikonu oluşturulabildi), rustc 1.100.1 (20ddd0171 2026-11-25), clippy 0.1.100, rustfmt 1.11.0.
**CPU koşuya göre değişti:**

| Koşu | CPU | S3 içeriği |
|---|---|---|
| 47702910092 | Intel Xeon Platinum 8573C | build/test/clippy; S3 koşusu `measure.ps1` ParserError ile çalışmadı |
| 47704525053 | AMD EPYC 7763 64-Core | S3 ilk koşu (hidden ui 4/s ilk gözlem) |
| 47704988165 | AMD EPYC 9V74 80-Core | Win32 pencere durumu doğrulaması |
| 47705444845 | AMD EPYC 9V74 80-Core | **aşağıdaki ölçüm tablosunun kaynağı** (hidden-quiet dahil) |
| 47706044205 | AMD EPYC 9V74 80-Core | son durumun tekrarı |

İş akışı: `.github/workflows/spikes-win.yml`.

## Gerçek sürümler (Cargo.lock)
eframe 0.38.0, egui 0.38.0, egui-wgpu 0.38.0, egui_glow 0.38.0, winit 0.30.13, glow 0.17.0, glutin 0.32.3, wgpu 30.0.2,
tray-icon 0.28.0, muda 0.22.2, windows-sys 0.61.2.

## Bağlayıcı hedefler (CI)
| Hedef | Durum | Kanıt |
|---|---|---|
| `cargo fmt --all -- --check` | GEÇTİ | koşu 47705444845 "S3 fmt" |
| `cargo build --release --locked` | GEÇTİ | aynı koşu |
| `cargo test --release --locked` | GEÇTİ — 3/3 (args, mod ayrıştırma, tray ikonu RGBA) | `test result: ok. 3 passed` |
| `cargo clippy --release --all-targets --locked -- -D warnings` | GEÇTİ (uyarı yok) | `s3-clippy.txt` |

## Yaşam döngüsü koşuları (CI koşu 47705444845, AMD EPYC 9V74, bilgi amaçlı; her biri warm 2 s + settle 2 s + ölçüm 8 s + `--restore`, bekçi 30 s)
Uygulama içi sayaçlar (`GetProcessTimes`, `ui()`/`logic()` sayısı) ölçüm penceresinde; `GetProcessTimes` çözünürlüğü
~15,6 ms olduğundan 8 s'de "0 tik" ≈ < %0,2 demektir (çözünürlük sınırında). GPU = WMI `GPUEngine` süreç toplamı, 1 s örnek.
win32 = süreç üst düzey pencereleri toplam/görünür/simge (konsol penceresi dahil; tray yardımcı pencereleri gizli).

| renderer / mod | açıldı mı | ui()/s | logic()/s | CPU (uygulama içi) | GPU örnek >0 | win32 t/v/i | geri getirme → ilk ui() |
|---|---|---|---|---|---|---|---|
| glow / tümü | **HAYIR** (OpenGL 2.0+ yok), exit 2 | – | – | – | – | – | – |
| wgpu / visible | evet | 4,00 | 4,00 | %1,56 | 4/4 | 7/2/0 | 0,2 ms (zaten görünür) |
| wgpu / minimized | evet | 0 | 0 | 0 tik | 0/6 | 7/2/1 | 114,2 ms |
| wgpu / hidden | evet | **4,00** | 4,00 | %2,54 | **6/6** | 7/1/0 | 55,3 ms |
| wgpu / hidden-quiet | evet | 0 | 0 | 0 tik | 0/6 | 7/1/0 | 100,5 ms |
| wgpu / destroyed | evet (yeniden yaratıldı) | 0 | 0 | 0 tik; Win32 pompa uyanışı 0 | 0/6 | 4/1/0 | 124,0 ms |

Tüm koşularda `tray: OK` (TrayIconBuilder::build başarılı), çökme yok, bekçi tetiklenmedi, koşu sonrası kalan süreç 0.
Geri getirme **simüle**dir (gerçek tıklamayla aynı işleyici, `request_restore`); `tray_events_total=0` (runner'da tıklama yok).

### Ham sayılar (artifact'lar 14 gün sonra silinir; buradaki satırlar eksiksiz kayıttır)
Koşu 47705444845 (EPYC 9V74), uygulama içi `RESULT` satırları (ölçüm penceresi wall=8.0 s):
```
Visible     cpu=0.125s => 1.562%  ui_calls=32 (4.00/s) logic_calls=32 (4.00/s) pump_wakes=0 window_alive=true   win32 7/2/0 -> 7/2/0  restore 0.2 ms
Minimized   cpu=0.000s => 0.000%  ui_calls=0 logic_calls=0 pump_wakes=0 window_alive=true                    win32 7/2/1 -> 7/2/1  restore 114.2 ms
Hidden      cpu=0.203s => 2.539%  ui_calls=32 (4.00/s) logic_calls=32 (4.00/s) pump_wakes=0 window_alive=true   win32 7/1/0 -> 7/1/0  restore 55.3 ms
HiddenQuiet cpu=0.000s => 0.000%  ui_calls=0 logic_calls=0 pump_wakes=0 window_alive=true                    win32 7/1/0 -> 7/1/0  restore 100.5 ms
Destroyed   cpu=0.000s => 0.000%  ui_calls=0 logic_calls=0 pump_wakes=0 window_alive=false                   win32 4/1/0 -> 4/1/0  restore 124.0 ms
glow (4 mod): ERROR run_native: egui_glow: OpenGL: egui_glow requires opengl 2.0+.   exit code 2
```
Aynı koşu, dış ölçüm (`measure.ps1`; Get-Process CPU farkı gerçek örnekleme süresine bölünür; GPU = süreç GPUEngine toplamı):
```
visible      7.9-8.0s penceresi: CPU 1.562%  GPU ort 1.00% max 1.00% >0 örnek 4/4
minimized    7.7s: CPU 0.000%  GPU ort 0.00% max 0.00% 0/6
hidden       7.6s: CPU 2.657%  GPU ort 1.00% max 1.00% 6/6
hidden-quiet 7.6s: CPU 0.000%  GPU ort 0.00% max 0.00% 0/6
destroyed    7.6s: CPU 0.000%  GPU ort 0.00% max 0.00% 0/6
```
Diğer koşularda uygulama içi değerler (aynı yön):

| Koşu (CPU) | visible | minimized | hidden | hidden-quiet | destroyed |
|---|---|---|---|---|---|
| 47704525053 (EPYC 7763) | cpu 0.141 s (%1,758), ui 4/s, geri 0.2 ms | 0, ui 0, geri 117.3 ms | cpu 0.156 s (%1,953), ui 4/s, geri 69.9 ms | (mod yoktu) | 0, ui 0, pompa 0, geri 159.4 ms |
| 47704988165 (EPYC 9V74) | cpu 0.125 s (%1,562), ui 4/s, win32 7/2/0 | 0, ui 0, win32 7/2/1, geri 112.9 ms | cpu 0.141 s (%1,758), ui 4/s, win32 7/1/0, geri 50.7 ms | (mod yoktu) | 0, ui 0, win32 4/1/0, geri 114.9 ms |
| 47706044205 (EPYC 9V74) | cpu 0.125 s (%1,562), ui 4/s, geri 0.2 ms | 0, ui 0, geri 114.2 ms | cpu 0.172 s (%2,148), ui 4/s, geri 51.9 ms | 0, ui 0, geri 100.6 ms | 0, ui 0, geri 117.6 ms |

Dış ölçüm, koşu 47704525053 (o sürümde örnekleme döngüsü ölçüm süresini aşıyordu; yalnızca bilgi): hidden CPU %3,320, GPU
ort 1.12% max 2.00% 8/8; minimized %0,000, GPU 1/8 (max 1.00%); destroyed %2,930 (pencere restore sonrası dahil), GPU 1/8;
visible: süreç örnekleme bitmeden çıktı. Koşu 47704988165: hidden %1,227 GPU 6/6; visible %1,562 GPU 5/5; minimized ve
destroyed %0,000 GPU 0/6.

## Kabul / karar kuralı
| Ölçüt | Durum |
|---|---|
| Derlenir, testler ve clippy geçer | **GEÇTİ** (CI) |
| Pencere/grafik bağlamı oluşuyor mu | wgpu: GEÇTİ (WARP); glow: **KALDI** (runner'da OpenGL 2.0+ yok) |
| Gizle/küçült/yok et-yeniden yarat çökmeden dönüyor mu | GEÇTİ (wgpu, CI, simüle geri getirme) |
| Tray ikonu oluşturma | GEÇTİ (`tray: OK`) — gerçek tıklama ÇALIŞTIRILAMADI |
| Gizliyken ui/çizim duruyor mu | hidden: **HAYIR** (4/s); hidden-quiet / minimized / destroyed: EVET (CI) |
| glow × mod CPU/GPU | ÇALIŞTIRILAMADI (CI'da glow açılmıyor; PC-A SAC) |
| **Karar kuralı (<%0,2 tek çekirdek, GPU yok)** | **Sonuçsuz.** CI'da hidden-quiet/minimized/destroyed 0 tik ve 0 GPU örneği verdi, ama yazılım render + 8 s pencere + 15,6 ms çözünürlük kabul ölçümü değildir. |

## ÇALIŞTIRILAMADI — elle (PC-A'da SAC kararı sonrası, ya da PC-B'de)
Derleme: `$env:CARGO_TARGET_DIR = "$env:LOCALAPPDATA\SefaVoice-build\s3"; cd spikes\s3-gui-tray; cargo build --release --locked`
1. Gerçek GPU ile CPU/GPU (her biri 60 s; GPU sütunu Görev Yöneticisi'nin kullandığı aynı WMI sayacı):
   ```
   foreach ($r in 'glow','wgpu') { foreach ($m in 'visible','minimized','hidden','hidden-quiet','destroyed') { .\measure.ps1 -Renderer $r -Mode $m -Measure 60 -Restore } }
   ```
   Kaydedilecek: her satır için `RESULT ...` (CPU %, ui/logic/s), dış "Get-Process CPU farkı", "GPU ... sıfırdan büyük örnek",
   `GL:`/`WGPU adapter:` satırı (hangi GPU/sürücü), Windows sürümü, GPU modeli.
   Karar: gizli/yok edilmiş durumda < %0,2 tek çekirdek **ve** GPU örneklerinin tümü 0 olan yaklaşım.
2. Gerçek tray tıklaması: `.\measure.ps1 -Renderer glow -Mode hidden-quiet -Measure 10 -Manual`; çıktıda
   `MANUAL: şimdi tray ikonuna SOL tıklayın` görününce bildirim alanındaki mavi kareye sol tıklayın (gizli simgeler `^`
   altında olabilir); `RESTORE_RESULT source=REAL tray click ... ms` satırını kaydedin. `destroyed` ile tekrarlayın.
3. glow'un gerçek sürücüde açıldığını doğrulayın (`GL: vendor=... renderer=... version=...` satırı).

## ADR-007 değişiklik önerileri (Fable karar verir)
- "Tray yaşam döngüsü" maddesine ekle: eframe 0.38'de `Visible(false)` pencereyi Win32'de gizler ama eframe onu
  görünür sayar; uygulama gizli durumunu kendisi izlemeli ve gizliyken `request_repaint_after` çağırmamalı
  (ölçüm: hidden 4 ui/s → hidden-quiet 0). Alternatif olarak küçültme ve yok et/yeniden yarat da CI'da 0 verdi.
- Renderer: glow, OpenGL 2.0+ olmayan makinede (VM/RDP/temel sürücü) açılmıyor. Seçenekler: (a) glow kalır + açılış
  hatasında wgpu'ya düş (iki renderer da derlenir, ikili büyür), (b) wgpu varsayılan, (c) glow kalır ve sınır belgelenir.
  Karar PC-A/PC-B gerçek GPU ölçümünden sonra.
