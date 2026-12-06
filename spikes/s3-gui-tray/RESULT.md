# S3 — eframe/egui 0.38 + tray yaşam döngüsü — sonuç

**Durum: BLOCKED — çalıştırılamadı.** Spike kodu yazıldı; derlenemedi, **hiçbir CPU/GPU ölçümü yapılmadı**.

## Engel (aynen)
`cargo build --release` (Rust 1.100.1, `CARGO_TARGET_DIR=%LOCALAPPDATA%\SefaVoice-build\s3`):
```
error: failed to run custom build command for `quote v1.0.47`
  Uygulama Denetimi ilkesi bu dosyayı engelledi. (os error 4551)
```
Aynı hata: `khronos_api`, `thiserror`, `parking_lot_core`, `zerocopy`. Neden: Windows 11 Smart App Control açık (enforce); imzasız, itibarı olmayan build script exe'leri engelleniyor. Ayrıntı: `spikes/s6-audio-io/RESULT.md`.

## Gerçek sürümler (`cargo tree`)
eframe 0.38.0, winit 0.30.13, glow 0.17.0, wgpu 30.0.2, tray-icon 0.28.0.

## Kaynak okumasıyla doğrulanan (ölçüm DEĞİL) — eframe 0.38.0
- `App` trait'i ikiye ayrıldı: `logic(&mut self, ctx, frame)` ve `ui(&mut self, ui, frame)`. Belgeye göre pencere gizliyken **egui geçişi ve çizim yapılmaz**; yalnızca biri `request_repaint` çağırdıysa `logic` çalışır (`ViewportCommand::RequestPaintWhileHidden` ile zorlanabilir).
- `native/run.rs`: gizli/küçültülmüş pencerede yeniden çizim istekleri en az 100 ms aralığa kısılır (`INVISIBLE_WINDOW_REPAINT_INTERVAL`, egui #7776 / #5229 düzeltmesi); her döngüde `ControlFlow::Wait/WaitUntil` açıkça kuruluyor (#8326). İstek yoksa olay döngüsü uyur.
- `glow_integration.rs`: `is_visible == false` ise yalnızca `update_logic_only` çalışır, ardından `sleep_if_invisible_or_minimized` 10 ms uyur; boyama yok. **Küçültülmüş** pencere `visible()==true` sayılabilir; bu durumda boyamanın sürüp sürmediği kaynaktan net değil → ölçülmeli.
- `run_and_return: true` ile olay döngüsü thread-local'da yeniden kullanılır; pencereyi yok edip `run_native`'i tekrar çağırmak destekleniyor. `run_and_return: false` iken kapanış `std::process::exit(0)` çağırır (tray uygulaması için uygun değil).
- tray-icon 0.28: `TrayIconEvent::set_event_handler` (Click{button, button_state}, DoubleClick); ikon, mesajları pompalanan thread'de yaratılmalı.

## Hazır ölçüm
`spikes/s3-gui-tray/src/main.rs`: tek süreç = tek (renderer, mod). Denetleyici thread zaman çizelgesini sürer (ölçüm penceresinde hiç uyandırma yapmaz), `GetProcessTimes` ile CPU, `ui()`/`logic()` çağrı sayıları, destroyed modunda Win32 pompa uyanışları; `--restore` gerçek tray tıklamasıyla aynı işleyiciyi çağırır ve "geri getirme → ilk ui()" süresini yazar. Bekçi thread süreci `--timeout` sonunda kapatır.
`spikes/s3-gui-tray/measure.ps1`: aynı süreç için her saniye GPU motoru kullanımı (WMI `Win32_PerfFormattedData_GPUPerformanceCounters_GPUEngine`, yerelleştirilmemiş) ve `Get-Process` CPU farkı; sonunda kalan süreç sayısını yazar.

Engel kalkınca (8 koşu, her biri ~70 s):
```
$env:CARGO_TARGET_DIR = "$env:LOCALAPPDATA\SefaVoice-build\s3"; cargo build --release
foreach ($r in 'glow','wgpu') { foreach ($m in 'visible','minimized','hidden','destroyed') { .\measure.ps1 -Renderer $r -Mode $m -Measure 60 -Restore } }
```

## Elle adım (ÇALIŞTIRILAMADI — elle): gerçek tray tıklaması
1. `.\measure.ps1 -Renderer glow -Mode hidden -Measure 10 -Manual`
2. Çıktıda `MANUAL: şimdi tray ikonuna SOL tıklayın` görününce bildirim alanındaki mavi kare ikona sol tıklayın (gizli simgeler `^` altında olabilir).
3. `RESTORE_RESULT source=REAL tray click ... ms` satırını kaydedin. `destroyed` moduyla tekrarlayın.

## Kabul / karar kuralı
| Ölçüt | Durum |
|---|---|
| glow / wgpu × görünür-boşta / küçültülmüş / gizli / yok edilmiş: CPU | ÇALIŞTIRILAMADI (SAC) |
| GPU etkinliği | ÇALIŞTIRILAMADI |
| Gizliyken çizim duruyor mu | Kaynakta EVET (gizli); küçültülmüş belirsiz; ölçüm yok |
| Olay döngüsü yaşıyor mu | Kaynakta EVET (`logic` + `request_repaint`); ölçüm yok |
| Tray'den geri getirme (simüle) | ÇALIŞTIRILAMADI |
| Tray'den geri getirme (gerçek tıklama) | ÇALIŞTIRILAMADI — elle |
| **Karar kuralı (<%0,2 tek çekirdek, GPU yok)** | **Sonuçsuz (ölçüm yok).** ADR-007'yi geçersiz kılan bulgu yok. |
