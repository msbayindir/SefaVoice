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
