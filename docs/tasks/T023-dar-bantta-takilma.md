# T023 — Dar bantta düşük kademede takılma (T009-D3)

**Kullanıcı kararı (2026-12-23, Faz 2):** dar bantta takılma düzeltilsin. Tam süreç (ses/ağ uyarlama algoritması).

## Amaç
Hat sınırı bir bit hızı basamağının tel hızının hemen altındaysa denetleyici o basamakta kalır, darboğazda kalıcı kuyruk (≈250 ms) oluşur ve boşalmaz. Bu, ses gecikmesini ve oyun pingini büyütür. Yeniden üretim kaydı: [REVIEW.md](../REVIEW.md) "Faz 1 doğrulama koşuları" (soyut modelde 65,0–65,8 kbps; ayrıca 57,1–57,7 (kayıp %12–13), 73,3–73,6, 89,4, 49,0–49,7 kbps bantları).

## Tasarım sınırları (entegratör)
1. Değişiklik yalnız hız denetleyicisinin karar mantığındadır (`sv-engine/src/adapt.rs`). Yön: **kalıcı kuyruk işareti (RTT tabanın belirgin üstünde ve düşmüyor) sürüyorsa bir basamak daha in**; kesin kural uygulayıcının, gerekçesiyle raporlanır.
2. **İyi hatta davranış değişmez:** temiz/geniş hatta en üst basamakta kalır; mevcut yukarı çıkma bekleme süreleri kısalmaz. Kullanıcının önceliği çalışan bağlantıyı ve ses kalitesini korumaktır.
3. Salınım yok: darboğazda basamaklar arasında sürekli gidip gelme sınırlıdır (ölçüt aşağıda).
4. Tel biçimi, `EncoderParams`, basamak tablosu (64/48/32/24 ve Dayanıklı profil), jitter tamponu hedefleri ve gecikme tamponları **değişmez**. Yeni bağımlılık yok. Sıcak yolda ayırma/kilit/log yok.
5. Sabitler adlandırılır ve testle sabitlenir.

## Yetkili dosyalar
`crates/sv-engine/src/adapt.rs`, `crates/sv-engine/tests/adapt_controller.rs` ve darboğaz benzetiminin bulunduğu mevcut test/araç dosyaları (yalnız test ve ölçüm eklemek için). Başka dosya gerekiyorsa dur ve bildir.

## Kabul kriterleri
1. Kapılar: fmt, clippy `-D warnings`, test ×2 (yalıtılmış derleme yuvası), release.
2. Yeni otomatik test: soyut darboğaz modelinde 45–95 kbps aralığı ≤ 0,5 kbps adımla taranır; yakınsama sonrasında (ilk 20 sn dışında) **hiçbir noktada** ortalama kuyruk > 60 ms ve kayıp > %3 kalıcı olmaz. Yukarıdaki beş kilit bandı ayrıca adıyla sınanır.
3. Sınır kalkınca toparlanma süresi bugünkünden kötü olmaz (bugün ≈ 4 sn; ölç ve raporla).
4. Salınım: sabit darboğazda yakınsamadan sonra dakikada en çok 2 basamak değişimi.
5. Temiz hatta 10 dk benzetim: en üst basamaktan hiç inmez. Mevcut `adapt_controller` testlerinin hepsi geçer; değiştirilen her mevcut beklenti raporda gerekçelendirilir.
6. Gerçek Opus'lu matris benzetimi önce/sonra tablosu (aynı tohum): hiçbir hücrede kayıp ya da kuyruk kötüleşmez; kötüleşen varsa raporda açıkça yazılır.

## Entegratör kararları (2026-12-23, uygulama raporundan sonra)
- **Kriter 2:** 49,6 kbps'in altında hiçbir basamak hatta sığmaz (en düşük basamağın tel hızı 49,6 kbps); orada kuyruk hedefi fiziksel olarak karşılanamaz. Kabul ölçütü: 50,0–95 kbps'te ortalama kuyruk ≤ 60 ms ve kayıp ≤ %3; 49,7–49,9'da ≤ 120 ms; altında denetleyici en düşük basamakta kalır ve kayıp kaçınılmaz en aza yakındır.
- **Kriter 3:** eski kilit bantlarında uzun (≥ 60 sn) darboğazdan sonra toparlanma yavaşlayabilir (eski kod takılı kaldığı için başarısız deneme saymıyordu); T009'da kabul edilen sınırlar (kısa sonrası ≤ 5 sn, uzun sonrası ≤ 19 sn) mevcut testlerde korunur. Kabul.
- **Kriter 4 gevşetildi:** "dakikada ≤ 2" ölçütü, T009'da kabul edilen yukarı deneme aralığıyla (≥ 16 sn) çelişiyor; kilitli olmayan hatlarda bu değişiklikten önce de dakikada 4–8 değişim vardı. Yeni ölçüt: **dakikada ≤ 8** ve temiz hatta **0**. Yukarı denemenin yeniden tasarımı bu görevin dışında.
- **Kriter 6:** 90 hücrenin 5'inde kuyruk 1–2 ms artıyor, kayıp hiçbir hücrede artmıyor; kabul (gürültü düzeyinde; denetçi doğrular).

## Entegratör kararları — 2. tur (2026-12-23, denetim 1'den sonra)
**Öncelik kuralı: geniş/iyi hat T023 öncesinden kötü olamaz; bu, bir kilit bandının çözülmesiyle çelişirse o bant kilitli kalır.** Buna göre kabul edilen istisnalar (testlerde adıyla; hepsinde "eskisinden kötü değil" korunur):
- 89,4–89,5 kbps yeniden kilitli (T023 öncesiyle aynı); 73,4 kbps yalnız kısmen iyileşir (200 → 123 ms).
- 49,7 kbps'te sınır 150 ms; 58,8–58,9'da 66 ms.
- 49,7 kbps'in altında (hiçbir basamak sığmaz) kaçınılmaz kaybın üstüne +2 puan; iyileşme yaklaşık 12 dk sürer, sonra kesin sınır (40 deneme iptali) dolunca eskiye döner.
- Kanıtı yalnız iptal edilen deneme olan kuyruk için bekleme 3 sn yerine 7 sn.
- Yeni kabul ölçütü: "geniş hat eskisinden kötü değil" test grubu (yol değişimi %0,2–8 kayıp, başka cihazın indirmesi, yavaş RTT yükselişi, Wi-Fi takılmaları): ortalama en çok 0,5 kbps düşük, 24 kbps'te geçen süre en çok +1,5 puan, en uzun düşük dönem en çok +35 sn.

## Elle test (T023-GC — ÇALIŞTIRILMADI)
Telefon internet paylaşımı gibi dar bir hatta 10 dk görüşme: ses gecikmesi zamanla büyümüyor, oyun pingi ilk dakikadaki düzeyde kalıyor.

## Rapor formatı
Durum; başlangıç commit'i; değişen dosyalar; seçilen kural ve gerekçesi; komutlar ve gerçek çıktı; kabul kriterleri tek tek (test adıyla); önce/sonra tabloları; DOĞRULANMADI listesi; sapmalar; riskler.
