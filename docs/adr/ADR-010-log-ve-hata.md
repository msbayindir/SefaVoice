# ADR-010 Loglama, hata ve panik politikası

- **Durum:** Kabul edildi (plan aşaması). Uygulamayla **doğrulanmadı**; aşağıdaki doğrulama adımları sonucu değiştirebilir.
- **Tarih:** 2026-12-06
- **Karar veren:** Fable (baş mimar); bağımsız denetim kaydı: [../REVIEW.md](../REVIEW.md)
- **İlgili görevler:** T001, T005, T013

## Bağlam
Ürün gereksinimleri ve araştırma kanıtı: [../PLAN.md](../PLAN.md) §0 ve [../RESEARCH.md](../RESEARCH.md).

## Karar, gerekçe, alternatifler ve fallback
`tracing`; RT thread'lerinden log yalnızca kilitsiz kuyrukla, RT dışı yazıcıya. Anahtar, davet, sır ve IP **hiçbir düzeyde** loglanmaz: `zeroize`/redakte eden `Debug` newtype'ları; yükü ayıklayan panik kancası; minidump yazıcısı yok. Loglar kullanıcıya özel dizinde, döndürmeli ve boyut sınırlı. Crate'ler arası yapılandırılmış hata tipleri. Ses/pipeline thread'i panikte **pipeline yeniden başlatılır**, süreç düşmez.

## Doğrulama
T001: redakte eden tipler ve panik kancası iskeleti. T005: pipeline panikte yeniden başlatma testi. T013: log kanarya taraması (sahte sır/anahtar/IP tüm loglarda aranır).

## Değişiklik kaydı
- 2026-12-06: İlk sürüm (plan revizyon 4).
