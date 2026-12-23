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

## Elle test (T023-GC — ÇALIŞTIRILMADI)
Telefon internet paylaşımı gibi dar bir hatta 10 dk görüşme: ses gecikmesi zamanla büyümüyor, oyun pingi ilk dakikadaki düzeyde kalıyor.

## Rapor formatı
Durum; başlangıç commit'i; değişen dosyalar; seçilen kural ve gerekçesi; komutlar ve gerçek çıktı; kabul kriterleri tek tek (test adıyla); önce/sonra tabloları; DOĞRULANMADI listesi; sapmalar; riskler.
