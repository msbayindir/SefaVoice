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
