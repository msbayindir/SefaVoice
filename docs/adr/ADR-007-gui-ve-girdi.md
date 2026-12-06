# ADR-007 GUI ve girdi

- **Durum:** Kabul edildi (plan aşaması). Uygulamayla **doğrulanmadı**; aşağıdaki doğrulama adımları sonucu değiştirebilir.
- **Tarih:** 2026-12-06
- **Karar veren:** Fable (baş mimar); bağımsız denetim kaydı: [../REVIEW.md](../REVIEW.md)
- **İlgili görevler:** T000, T011, T012, T013

## Bağlam
Ürün gereksinimleri ve araştırma kanıtı: [../PLAN.md](../PLAN.md) §0 ve [../RESEARCH.md](../RESEARCH.md).

## Karar, gerekçe, alternatifler ve fallback
- **eframe/egui 0.38, `glow` renderer**; fallback ham Win32. Motor UI'dan tamamen bağımsız; UI yalnızca görünürken `request_repaint_after(250 ms)`.
- **Tray yaşam döngüsü doğrulanmadı (S3):** varsayılan yaklaşım pencereyi **gizlemek** (olay döngüsü yaşar), tray ve mesaj pompası platform thread'inde. Gizli pencere CPU hatası (egui #7776) düzeltilmiş görünüyor ama yeniden ölçülür; alternatif: küçültme veya pencereyi yok edip yeniden yaratma.
- PTT/kısayol: **Raw Input (`RIDEV_INPUTSINK`), message-only pencere, ayrı thread** (Mumble yöntemi; tuşu oyundan çalmaz; fare yan tuşları). Fallback: isteğe bağlı LL hook. **Doğrulanmadı:** `HWND_MESSAGE` ile INPUTSINK, tam ekran ve yükseltilmiş oyun davranışı, anti-cheat tutumu → T011'de gerçek oyunla test.
- **Ana süreç asla yükseltilmez** (ağ ayrıştırıcıları yüksek bütünlükte çalışmasın); yükseltilmiş oyunda PTT sınırı belgelenir.

## Doğrulama
T000/S3: gizle/göster/yok et + tray pompası, gizliyken CPU/GPU. T011: Raw Input PTT'nin tam ekran ve yükseltilmiş oyunda davranışı. T012: UI boşta ölçütü. T013: oyun FPS etkisi.

## Değişiklik kaydı
- 2026-12-06: İlk sürüm (plan revizyon 4).
- 2026-12-07: T000 S3 sonucu işlendi (aşağıdaki ek).

## Ek A — T000 S3 sonucu (2026-12-07)
Kanıt: `spikes/s3-gui-tray/RESULT.md` (dal `t000/win`), CI koşuları 47704525053–47706044205; bağımsız inceleme: KRİTİK/YÜKSEK yok. **Karar kuralı (gizliyken <%0.2 CPU, GPU etkinliği yok) SONUÇSUZ:** ölçümler GPU'suz Hyper-V runner'ında, yazılım render (WARP) ile ve 8 s pencereyle yapıldı; gerçek GPU'da ve gerçek tray tıklamasıyla ÇALIŞTIRILAMADI.

- **eframe 0.38, `ViewportCommand::Visible(false)` (SW_HIDE) ile gizlenen pencerede uygulamanın repaint isteklerini bastırmaz** (küçültmede bastırır). Spike'ta gizliyken `request_repaint_after(250 ms)` sürünce `ui()` 4/s çağrıldı; istek kesilince (`hidden-quiet`) ui=0, CPU 0 tik, GPU örneği 0/6. → **Zorunlu kural:** uygulama gizli durumunu kendisi izler; gizliyken hiçbir yeniden çizim istemez; tray olayı `set_event_handler` içinden tek bir `request_repaint` ile uyandırır. Test: gizliyken `ui()` sayacı artmaz (T006/T011).
- `run_and_return: true` zorunlu (`false` iken pencere kapanınca `process::exit(0)`). Yok et–yeniden yarat ve gizle–göster yaşam döngüleri çökmeden döndü (wgpu/WARP); geri getirme → ilk `ui()` ≈ 100–125 ms (simüle tıklama).
- eframe 0.38'de `App` `logic`/`ui` olarak ayrıldı; motorla konuşan kısım `logic`'te değil, motor tarafında kalır (UI ses yolunda değildir).
- **Renderer:** `glow`, OpenGL 2.0+ sunmayan ortamda (VM, RDP, temel ekran sürücüsü) hiç açılmıyor; `wgpu` aynı ortamda DX12/WARP ile açılıyor. **Karar ertelendi (gerçek GPU ölçümü, T006/T011):** geçici varsayılan `glow` + açılamazsa `wgpu`'ya düşme; ikili boyutu ve boşta GPU kullanımı ölçülünce kesinleşir.
