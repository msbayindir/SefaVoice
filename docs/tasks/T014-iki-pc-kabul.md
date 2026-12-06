# T014 — İki fiziksel PC kabul testi ve soak

**Durum:** PLANNED

## Amaç
İki kardeşin kendi bilgisayarlarında, kendi mikrofon/kulaklıklarıyla, gerçek oyun sırasında ürünün kabul ölçütlerini karşıladığını doğrulamak. Bu görevi **kullanıcılar** uygular; ajan yönergeyi hazırlar ve sonuçları işler.

## Kapsam dışı
Kod değişikliği (bulunan hatalar yeni düzeltme görevleri olarak açılır).

## Önkoşullar
T013 kabul edilmiş; dağıtım klasörü ve SHA-256'sı hazır.

## Bağımlı görevler
T013.

## Yetkili dosyalar/modüller
`docs/ACCEPTANCE.md` (yönerge ve sonuç formu). Sonuçların PERFORMANCE/STATUS/REVIEW'a işlenmesi Fable'da.

## İlgili ADR
Tümü; ölçütler [TEST_PLAN](../TEST_PLAN.md) ve [PERFORMANCE](../PERFORMANCE.md).

## Beklenen davranış ve arayüz sözleşmesi
Kullanıcının adım adım izleyebileceği, teknik bilgi gerektirmeyen yönerge:
1. **Kurulum:** klasörü kopyala; SHA-256'yı ikinci kanaldan doğrula; ilk çalıştırma (SmartScreen / güvenlik duvarı istemi).
2. **Eşleşme:** oda oluştur, daveti güvenilen kanaldan gönder, SAS kelimelerini sesli karşılaştır, onayla.
3. **Temel görüşme:** 15 dk; mute, deafen, PTT, cihaz değiştirme, mikrofon testi.
4. **Ses kalitesi:** `Ham` / `Hafif` / `Yüksek` kiplerinde karşılıklı dinleme; fan, klavye, fare gürültüsüyle; form: doğal mı, robotik mi, ünsüz kaybı var mı.
5. **Gecikme:** fiziksel click yöntemi ([TEST_PLAN §6](../TEST_PLAN.md)), ≥20 tekrar.
6. **Oyun:** birlikte oynanan gerçek oyunda uygulama kapalı / açık koşulları; oyun içi ping ve PresentMon kaydı ([PERFORMANCE §6](../PERFORMANCE.md)).
7. **Dayanıklılık:** kulaklık çıkar/tak; Bluetooth varsa bağlan/kop; uyku/uyanma; Wi-Fi ↔ Ethernet; modem yeniden başlatma; uygulamayı kapat-aç (davetsiz yeniden bağlanma).
8. **Soak:** ≥3 saatlik görüşme (oyunla); sonunda uygulama içi sayaçların ve bellek kullanımının ekran görüntüsü.
9. **Kıyas (isteğe bağlı ama önerilir):** aynı koşulda Mumble ile gecikme ve dinleme.
10. **Geri alma denemesi:** "Eşi unut" sonrası bağlanamadığının ve yeniden eşleşmenin doğrulanması.

Her adım için: beklenen sonuç, nasıl kaydedileceği, sorun olursa hangi logun (sır içermediği doğrulanmış) paylaşılacağı.

## Güvenlik / gerçek zamanlı sınırlar
Yönerge kullanıcıdan modem/güvenlik duvarı değişikliğini **kendisinin** yapmasını ister; uygulama yapmaz. Paylaşılacak loglar sır/IP içermez (T013 kanarya testi).

## Testler ve ölçüm yöntemi
Yukarıdaki adımlar; tüm sayılar [PERFORMANCE §1](../PERFORMANCE.md) kayıt kuralıyla, iki PC'nin donanım bilgisiyle.

## Kabul kriterleri
- [ ] Ağızdan-kulağa medyan ≤140 ms + ağ tek yön (esnek hedef ≤100 ms) — ölçülen değer ve ağ koşuluyla.
- [ ] Oyun ping ve FPS farkı ≤ gürültü tabanı.
- [ ] ≥3 saat soak: çökme yok, bellek büyümesi <10 MB, underrun/overrun 0 ya da sayısı raporlu.
- [ ] Dayanıklılık adımlarının her birinde <5 s toparlanma ya da sapma kayıtlı.
- [ ] İki kullanıcı da varsayılan kipte sesi "doğal" olarak değerlendiriyor; "robotik" işareti yok.
- [ ] Bağlantı yolu (doğrudan / IPv6 / delinmiş / overlay) açıkça kayıtlı.
- [ ] Karşılanmayan her ölçüt için takip görevi önerildi.

## Reviewer checklist
- Sonuçlar gerçekten iki fiziksel PC'den mi; hangi adımlar atlandı?
- Öznel değerlendirmeler ölçüm gibi sunulmuş mu?
- Mumble kıyası yapılmadıysa herhangi bir üstünlük iddiası var mı?

## Geri alma yöntemi
Uygulanmaz (yalnızca test). Bkz. [README](README.md).

## Rapor formatı
[README](README.md) + doldurulmuş kabul formu.
