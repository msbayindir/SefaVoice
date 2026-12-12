# T007 — İki PC internet görüşmesi (M1 kapısı)

**Durum:** PLANNED

## Amaç
İki farklı evdeki PC arasında internet üzerinden gerçek, şifreli, çift yönlü görüşmeyi doğrulamak; ilk gerçek gecikme ve trafik ölçümlerini kaydetmek. Bu görev MVP'nin kapısıdır.

## Kapsam dışı
Hole punching, STUN, UPnP (T010). Yeni özellik. Bu görevde yalnızca bulunan hatalar düzeltilir.

## Önkoşullar
**Sıra değişikliği (kullanıcı kararı 2026-12-12):** kullanıcı modemde kapı yönlendirmesi yapmayacak; M1'in internet ayağı T010 (delik açma) kabul edildikten sonra koşulur. Aşağıdaki "kamu IPv4 → kullanıcı port yönlendirir" yolu bu kararla kullanılmaz.

- T006 kabul edilmiş.
- **Engelleyici:** [PLAN §7.2](../PLAN.md) ağ kontrolünün iki ev için sonucu (kamu IP mi CGNAT mı; IPv6 var mı).

## Bağımlı görevler
T006. T008–T011 bunu bekler.

## Yetkili dosyalar/modüller
`docs/PERFORMANCE.md` ve `docs/STATUS.md` için veri (belgeleri Fable günceller). Kod: yalnızca bu testte bulunan hataların düzeltmesi, ilgili görevin sahip olduğu dosyalarda ve entegratör sırasıyla.

## İlgili ADR
[002](../adr/ADR-002-baglanti-ve-davet.md), [001](../adr/ADR-001-transport.md)

## Beklenen davranış ve arayüz sözleşmesi
Ağ durumuna göre yol:
| Durum | M1 yolu |
|---|---|
| En az bir tarafta kamu IPv4 | O taraf host; kullanıcı modemde **kendisi** UDP port yönlendirir |
| İki tarafta global IPv6 | IPv6 adayıyla; gerekirse kullanıcı güvenlik duvarı kuralını kendisi ekler |
| Çift CGNAT ve IPv6 yok | Kullanıcının kuracağı overlay (ör. Tailscale) üzerinden; sonuç "overlay ile" olarak kaydedilir; doğrudan bağlantı T010'a kalır |

Kullanıcıya adım adım yönerge hazırlanır (port yönlendirme, güvenlik duvarı istemi, davet paylaşımı, SAS karşılaştırma).

## Devir ekleri (2026-12-07, bağlayıcı — T002/T005/T006 incelemelerinden)
- **Önce elle testler:** T002-GC, T005-GC, T006-GC, T004-PC ([REVIEW](../REVIEW.md)) bu görevle birlikte koşulur; sonuçlar donanım/Windows sürümü/ses cihazı/ağ koşulu ile kaydedilir.
- **T006-O3:** eş adresini kalıcı saklama kullanıcı kararına bağlı; karar yoksa adres elle girilir.
- **Kulakla değerlendirilecekler:** susturma açılışında 10–20 ms cümle başı kaybı (T005-D3); SAS sözde-kelimelerinin sesli karşılaştırılabilirliği (T006-D6).
- Yeniden bağlanma T006'da iskelettir (T006-D1); bu görevde bağlantı koparsa yeni arama beklenen davranıştır.

## Güvenlik / gerçek zamanlı sınırlar
Uygulama modem/firewall ayarı değiştirmez. Test sırasında gerçek davetler güvenilen kanaldan paylaşılır; loglar paylaşılmadan önce sır/IP içermediği doğrulanır.

## Testler ve ölçüm yöntemi
- 30 dk kesintisiz görüşme; sayaçlar (underrun, PLC oranı, RTT, kayıp, tel bitrate) saniyelik log.
- Ağızdan-kulağa gecikme: [TEST_PLAN §6](../TEST_PLAN.md) fiziksel yöntem, ≥20 tekrar.
- Paket yakalamayla sıfır dış istek.
- Tümü [PERFORMANCE §1](../PERFORMANCE.md) kayıt kuralıyla.

## Kabul kriterleri (M1)
- [ ] (a) [TEST_PLAN §3](../TEST_PLAN.md) RT güvenliği ve Trafik satırları geçer.
- [ ] (b) T004 güvenlik testleri hâlâ geçer.
- [ ] (c) İki PC arasında internet üzerinden 30 dk kesintisiz, çökmesiz, çift yönlü şifreli görüşme. Yol (doğrudan IPv4 / IPv6 / overlay) açıkça kayıtlı.
- [ ] (d) Ağızdan-kulağa gecikme ölçülüp kaydedildi (bu kapıda eşik yok).
- [ ] PERFORMANCE.md §2 referans donanım tablosu dolduruldu.

## Reviewer checklist
- Ölçüm kayıtları eksiksiz mi; "overlay ile" yapılan test doğrudan bağlantı gibi sunulmuş mu?
- Düzeltmeler sahiplik kurallarına uydu mu?
- Çalıştırılmayan madde "geçti" yazılmış mı?

## Geri alma yöntemi
[README](README.md).

## Rapor formatı
[README](README.md) + M1 kapı tablosu.
