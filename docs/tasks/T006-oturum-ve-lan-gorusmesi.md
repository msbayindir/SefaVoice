# T006 — Oturum durum makinesi, eşleşme ve iki PC LAN görüşmesi

**Durum:** ACCEPTED (kısmi) — 2026-12-07, `main-rqaht3` `411be85`, CI 47877745272. İki-PC kriterleri ÇALIŞTIRILMADI ([REVIEW](../REVIEW.md) T006-GC; adımlar aşağıda "Elle test").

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

## Devir ekleri (2026-12-07, bağlayıcı — T004/T005 incelemelerinden)
- **Yetkili dosyalar (ek, entegratör onaylı; T006 seri görevdir, paralel yazar yok):** `crates/sv-engine/src/controller.rs`, `crates/sv-engine/src/pipeline.rs` ve `crates/sv-engine/src/pipeline/**` (yalnız aşağıdaki maddeler için), `crates/sv-engine/src/lib.rs` (yalnız `session` modül bildirimi), `crates/sv-engine/tests/**`, `crates/sv-engine/Cargo.toml` ve `crates/sv-app/Cargo.toml` (yalnız workspace'te zaten bulunan bağımlılıklar), `Cargo.lock`, `.github/workflows/ci.yml` (yalnız `denormal` testine `--nocapture` adımı). `sv-core`/`sv-net` değişiklikleri aşağıdaki **önceden onaylı** listeyle sınırlıdır; başkası gerekirse dur ve bildir.
- **Önceden onaylı sözleşme/belge değişiklikleri (ilk commit, ayrı):** `ByeReason::SasRejected` (T001-Y3); `SessionCommand` PTT kapısı belgesi (`Controller::set_ptt_gate` kullanılır); `sv-net` `tx_wake_signal` belgesindeki "onay bekliyor" ifadesi → "kullanıcı onayı 2026-12-07" (T005-SC). Var olan tel baytları değişmez; değişiyorsa dur.
- **Susturma açılış kesimi (T005-D1, gizlilik):** susturma/sağırlaştırma açılış anının QPC değeri bir atomiğe yazılır; yakalama sink'i `CaptureInfo.qpc_position_100ns` damgası bundan eski paketleri atar ya da sıfırlar. Test: yakalama takılıyken açılış + birikimin ≥7 ms aralıklı parçalarla gelmesi → gönderilen susturma sesi 0. Sıcak yol kuralları aynen (yalnız atomik okuma/karşılaştırma). Belgedeki "kalanı 5 ms içinde gelir" ifadesi düzeltilir.
- **Başlangıç durumu (T005-D2):** oturum kodu yalnız `Controller::start_pipeline` kullanır; `attach`, pipeline'ın `media` yapılandırması denetleyicinin `media_start()` değeriyle uyuşmuyorsa reddeder. PTT yapılandırması denetleyicide tutulur ve başlangıç durumuna yazılır (PTT kullanıcısında mikrofon açık başlamaz).
- **Onay göstergesi (T005-D4):** UI susturma/sağırlaştırmayı yalnız `media_status().confirmed` true iken "uygulandı" gösterir; ≥1 s onaysız kalırsa uyarı gösterir. Restart'ta sayaç uzlaştırması yapılabiliyorsa yapılır.
- **Bağlama:** `PipelineConfig::for_transport` + `check_transport` zorunlu (kuyruk politikası tek kaynak).
- **Hata metni ve yeniden deneme (T004-D11/D12):** UI hata metni `NetError`'dan üretilir (`TransportError`'a çevrim kayıplıdır); otomatik yeniden deneme yazılırsa `AuthRejected(Busy)` için sınırlı bekleme (birkaç yüz ms … 3 s).
- **T004'ten:** mDNS duyurusu (T004-O7) bu görevde **yapılmaz** (yeni bağımlılık ve ağ davranışı ister; ayrı karar). Ret sonrası kapanış beklemesi (T004-D2) ve D4/D9/D10 `sv-net` değişikliği gerektiriyorsa rapora yazılır, yapılmaz ([REVIEW](../REVIEW.md)).
- **Elle kriterler** (iki PC LAN) bulut ortamında koşulamaz: "ÇALIŞTIRILMADI" yazılır, kullanıcı için adım adım talimat rapora eklenir.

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

## Elle test (iki Windows PC, aynı ev ağı; henüz ÇALIŞTIRILMADI)
Önkoşul: SAC kararı (iki PC'de de `sefavoice.exe` çalışabilmeli). Program normal kullanıcıyla açılır (yönetici değil). Her PC için Windows sürümü, ses aygıtı, işlemci, kablo/Wi-Fi not edilir.
1. A'da "Oda oluştur". Güvenlik duvarı ön açıklamasında "Anladım"; Windows penceresi çıkarsa "Özel ağlar" işaretliyken "Erişime izin ver".
2. A'da "Daveti kopyala", kodu B'ye güvenli bir yoldan ilet. Win+V pano geçmişinde kod görünmemeli.
3. B'de "Panodan yapıştır" → "Katıl". İki ekranda 4 kelime çıkar; sesli karşılaştırın, ikiniz de "Kelimeler aynı" deyin → "Görüşmede".
4. 15 dk konuşun. A'da "Sustur": B duymamalı, B'de "karşı tarafın mikrofonu kapalı" yazmalı. Pencereyi küçültün: konuşma sürmeli.
5. (İsteğe bağlı) Wireshark `udp` filtresi: yalnız iki PC arası trafik.
6. Görüşmeyi kapatın, iki programı kapatıp açın. A'nın ekranındaki "Bu bilgisayarın adresi"ni B'deki adres alanına girin, ikiniz de "Ara" → davetsiz ve kelime sormadan "Görüşmede".
7. Hata denemeleri: kullanılmış kod → "zaten kullanılmış ya da iptal edilmiş" iletisi; 5 dk'dan eski kod → "süresi dolmuş"; bir karakteri bozuk kod → "geçersiz"; kelimelerde "farklı" → iki tarafta iz kalmaz, "Ara" → "henüz eşleşmiş kimse yok".
