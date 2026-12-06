# ADR-008 Güvenlik ve kimlik — ayrıntı §3.4 ve §6

- **Durum:** Kabul edildi (plan aşaması). Uygulamayla **doğrulanmadı**; aşağıdaki doğrulama adımları sonucu değiştirebilir.
- **Tarih:** 2026-12-06
- **Karar veren:** Fable (baş mimar); bağımsız denetim kaydı: [../REVIEW.md](../REVIEW.md)
- **İlgili görevler:** T004, T006, T013

## Bağlam
Ürün gereksinimleri ve araştırma kanıtı: [../PLAN.md](../PLAN.md) §0 ve [../RESEARCH.md](../RESEARCH.md).

## Karar, gerekçe, alternatifler ve fallback
- Ed25519 kimlik anahtarı ilk açılışta üretilir. **Kimlik anahtarı ve sabitlenmiş eş kaydı tek bir DPAPI (CurrentUser) korumalı dosyada** (`windows` crate; DPAPI bütünlük de sağlar → eş listesine elle ekleme yapılamaz). Bu depo ayrı küçük bir crate'tir: **`sv-secrets` (trait + DPAPI uygulaması + bellek içi sahte), sahibi T004** — MVP görüşmelerinde (T006/T007) anahtar korumasız kalmaz. Fallback: `keyring` 4. Sonuç: taşınabilir klasör başka PC'ye taşınırsa yeniden eşleşme gerekir.
- **İptal edilebilirlik (somut):** bekleyen daveti iptal et; "Eşi unut" (sabitlemeyi sil, **etkin görüşmeyi sonlandır**, yeniden bağlanmayı durdur); "Kimliğimi yenile" (yeniden eşleşme gerekir); kayıp/ele geçirilmiş cihazda diğer taraf eşi unutur; **en çok 1 sabitlenmiş eş** — değiştirmek açık UI onayı ister. Her biri için test.
- Telemetri yok, ses kaydı yok, varsayılan dış ağ isteği sıfır (T004'ten itibaren paket yakalamayla doğrulanır).

## Doğrulama
T004: TEST_PLAN güvenlik testlerinin tamamı (doğrulayıcı negatifleri, Auth tekrarı, davet yaşam döngüsü, eşi unut / kimlik yenile). T006: geçici eşleşme ve çift taraflı SAS onayı. T013: log kanarya taraması.

## Değişiklik kaydı
- 2026-12-06: İlk sürüm (plan revizyon 4).
