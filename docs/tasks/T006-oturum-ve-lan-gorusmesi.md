# T006 — Oturum durum makinesi, eşleşme ve iki PC LAN görüşmesi

**Durum:** PLANNED

## Amaç
Oturum durum makinesini, davetle eşleşme ve zorunlu çift taraflı SAS onayı akışını ve asgari bir arayüzü kurmak; iki fiziksel PC arasında LAN'da şifreli çift yönlü görüşme yapmak.

## Kapsam dışı
İki yönlü davet/yanıt ve hole punching, tam yeniden bağlanma mantığı (T010). Tray, PTT, cihaz seçimi arayüzü, istatistik ekranı (T011/T012). DSP/AI.

## Önkoşullar
T005 kabul edilmiş. İki PC aynı ağda.

## Bağımlı görevler
T005. T007 bunu bekler.

## Yetkili dosyalar/modüller
`crates/sv-engine/src/session.rs`, `crates/sv-app/**` (asgari).

## İlgili ADR
[002](../adr/ADR-002-baglanti-ve-davet.md), [008](../adr/ADR-008-guvenlik-ve-kimlik.md), [007](../adr/ADR-007-gui-ve-girdi.md); [ARCHITECTURE §4–5](../ARCHITECTURE.md)

## Beklenen davranış ve arayüz sözleşmesi
- Durumlar: `Boşta`, `Dinliyor`, `Bağlanıyor`, `Doğrulanıyor`, `BağlıGeçici`, `Bağlı`, `YenidenBağlanıyor`, `YeniDavetGerekli` ([ARCHITECTURE §5](../ARCHITECTURE.md)).
- **Tek yönlü davet akışı:** oda oluştur → davet metni → katılımcı yapıştırır ve arar → Auth → `BağlıGeçici`.
- **Eşleşme:** iki tarafta SAS kelimeleri; iki taraf da onaylayınca anahtar `sv-secrets`'e sabitlenir ve `Bağlı`. Onaysız kapanış iz bırakmaz.
- **Eşleşmiş arama:** davet olmadan, son bilinen adresle; iki yönde TLS sabitleme; doğrudan `Bağlı`.
- Hata iletileri: "davet zaten kullanılmış", "davet süresi dolmuş", "anahtar uyuşmuyor", "güvenlik duvarı engelliyor olabilir".
- `EngineEvent` işleyicisinin iskeleti (`YenidenBağlanıyor`'a geçiş; asıl yeniden bağlanma mantığı T010).
- **Asgari UI (eframe + glow):** oda oluştur / davet kopyala (pano hariç tutma bayraklarıyla) / davet yapıştır / SAS onayı / mute / bağlantı durumu / kapat. Görsel cila yok.
- Dinleme yalnızca oda açıkken veya görüşme sırasında.
- İlk dinlemede Windows Güvenlik Duvarı istemi için uygulama içi ön açıklama.

## Güvenlik / gerçek zamanlı sınırlar
UI ses yolunda değildir; motorla yalnızca kanal/atomik üzerinden konuşur. Davet metni loglanmaz. Uygulama güvenlik duvarı kuralı eklemez. Tek sabitlenmiş eş sınırı; değiştirme açık onay ister.

## Testler ve ölçüm yöntemi
- CI: durum makinesi geçiş testleri (sahte transport, sahte saat); geçici → sabit geçişinin yalnızca çift onayla olması; onaysız kapanışta depo değişmemesi; MITM düzeneğinde SAS'ların farklı çıkması.
- Elle: iki PC LAN görüşmesi 15 dk; ikinci açılışta davetsiz yeniden arama; yanlış/süresi geçmiş/kullanılmış davet denemeleri.

## Kabul kriterleri
- [ ] İki PC arasında LAN'da çift yönlü şifreli ses (elle, iki makinenin ortam kaydıyla).
- [ ] SAS çift onayı olmadan sabitleme oluşmuyor (test).
- [ ] Uygulama yeniden başlatıldıktan sonra davetsiz bağlanılıyor.
- [ ] Kullanılmış/süresi geçmiş davet açık hata veriyor.
- [ ] Paket yakalamada yalnızca eşle (ve LAN'da mDNS ile) trafik var.
- [ ] UI kapalı/gizliyken ses sürüyor.

## Reviewer checklist
- Geçici eş için otomatik yeniden bağlanma ya da kalıcı kayıt sızıyor mu?
- Durum makinesinde ulaşılamayan/çıkışsız durum var mı?
- UI thread'i motoru bloke edebiliyor mu?
- Pano hariç tutma biçimleri gerçekten ayarlanıyor mu?

## Geri alma yöntemi
[README](README.md).

## Rapor formatı
[README](README.md).
