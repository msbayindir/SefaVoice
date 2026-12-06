# T000 risk spike'ları — özet

Atılabilir kod. Ürün crate'leri buradan kod **kopyalamaz**; yalnızca bulgular ADR'lere taşınır. Ayrıntı ve ham sayılar her spike'ın `RESULT.md` dosyasındadır.

**Ortam uyarısı:** PC-A'da Smart App Control yerel ikilileri engellediği için tüm koşular GitHub Actions `windows-latest` runner'ında yapıldı (paylaşımlı 2 vCPU, GPU ve ses cihazı yok, loopback ağ). **Buradaki hiçbir süre PC-A/PC-B kabul ölçümü değildir.**

| Spike | Soru | Sonuç | Karar kuralı | ADR |
|---|---|---|---|---|
| [S1](s1-quinn-dial/RESULT.md) | Tek sokette eşzamanlı arama, çapraz bağlantı, Auth/N7 | Loopback 100/100 × 2 set × 2 koşu; N7 davranışı doğru | LAN ölçütü: **loopback'te geçti**, gerçek LAN ve iki-NAT çalıştırılamadı. Tekilleştirme kuralı genişletildi | [ADR-002 Ek A](../docs/adr/ADR-002-baglanti-ve-davet.md) |
| [S2](s2-datagram-cc/RESULT.md) | Bozma altında datagram + tıkanıklık; ham açık anahtar | Tampon atımı %1.33–%4.87 (> %1); RFC 7250 çalışıyor; 0-RTT/bilet kapatılabiliyor | **Özel denetleyici gerekli** (runner kanıtı; T007'de yeniden ölçüm) | [ADR-001 Ek A](../docs/adr/ADR-001-transport.md) |
| [S3](s3-gui-tray/RESULT.md) | eframe gizle/göster/yok et + tray; gizliyken CPU/GPU | SW_HIDE'da repaint istekleri bastırılmıyor; istek kesilince 0; glow GL 2.0'sız açılmıyor | **Sonuçsuz** (gerçek GPU ve tray tıklaması yok) | [ADR-007 Ek A](../docs/adr/ADR-007-gui-ve-girdi.md) |
| [S4](s4-opus/RESULT.md) | Opus mod histogramı, FEC/LBRR | libopus 1.6.1; FEC plp ≥ 10 ile 32–64k'da hybrid + LBRR; plp = 0'da LBRR yok | Profiller kesinleşti (sentetik sinyal) | [ADR-004 Ek A](../docs/adr/ADR-004-codec.md) |
| [S5](s5-dsp-ai/RESULT.md) | sonora ve DFN3 gerçek zamanlı çalışıyor mu | sonora 0 allocation; DFN3 çalışıyor ama 2132 allocation/hop | DFN3 yalnızca izole thread'de aday; varsayılan `Hafif` | [ADR-005 Ek A](../docs/adr/ADR-005-dsp-ve-ai.md) |
| [S6](s6-audio-io/RESULT.md) | cpal ↔ wasapi gecikme, kategori/RAW/ducking | Derleniyor, testler geçiyor; **hiçbir ses ölçümü yok** | **Sonuçsuz** → T002'nin ilk işi | [ADR-003 Ek A](../docs/adr/ADR-003-windows-ses.md) |

Bağımsız inceleme: KRİTİK 0, YÜKSEK 0 — [docs/REVIEW.md](../docs/REVIEW.md) "T000 — spike incelemesi".

Elle koşulması gerekenler (SAC kararından sonra PC-A'da ya da PC-B'de): S6 `probe` / `matrix --ac3` / `jitter` / `loopback-latency` / `ducking-test`; S3 `measure.ps1 -Manual`; S1 `nat` kipi (iki PC, doğrulanmış NAT çifti). Adımlar ilgili `RESULT.md` dosyalarında.
