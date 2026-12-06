# S3 — eframe/egui 0.38 + tray yaşam döngüsü — sonuç

**Durum: KISMEN ÇALIŞTIRILDI (yalnızca CI).** Derleme, birim testleri, clippy ve kısa yaşam döngüsü koşuları
GitHub-hosted `windows-latest` runner'da yapıldı. **PC-A'da hiçbir şey çalıştırılmadı** (Smart App Control,
`os error 4551`). Runner'da GPU yok (`Microsoft Basic Render Driver`, WARP/yazılım); sayılar **kabul ölçümü değildir**.
**Karar kuralı (<%0,2 tek çekirdek + GPU etkinliği yok): sonuçsuz** — gerçek GPU/sürücüyle ölçülmedi.

## ADR-007 için önemli iki bulgu (CI'da gözlendi; PC-A'da doğrulanmalı)
1. **`ViewportCommand::Visible(false)` ile gizlenen pencerede eframe çizmeye devam ediyor.** Win32 `IsWindowVisible`
   = false iken (`win32_windows visible` sayısı yalnızca konsol penceresini gösteriyor) `ui()` 4/s çağrıldı, süreç GPU
   motoru örneklerinin 6/6'sı > 0. Kaynak: eframe 0.38 `ViewportInfo::visible()` yalnızca `minimized`/`occluded`'a bakıyor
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
GitHub-hosted windows-latest runner (PC-A değil): Windows Server 2025 Datacenter 10.0.26100, Intel Xeon Platinum 8573C
(1 çekirdek / 2 mantıksal), 8 GB, Hyper-V VM, ekran: Microsoft Hyper-V Video (GPU yok). Oturum: `UserInteractive=True`,
SessionId=2 (masaüstü penceresi ve tray ikonu oluşturulabildi). Rust 1.100.1, clippy 0.1.100, rustfmt 1.11.0.
İş akışı: `.github/workflows/spikes-win.yml`, koşu 47705444845 (ölçüm tablosu), önceki koşular 47702910092, 47704525053,
47704988165.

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

## Yaşam döngüsü koşuları (CI, bilgi amaçlı; her biri warm 2 s + settle 2 s + ölçüm 8 s + `--restore`, bekçi 30 s)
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
Koşu 2/3'te değerler aynı yöndeydi (hidden: ui 4/s, CPU %1,76–1,95; minimized/destroyed: 0).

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
