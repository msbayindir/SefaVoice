# T009 — Uyarlamalı jitter buffer, bitrate/FEC ve saat kayması

**Durum:** ACCEPTED (kısmi) — 2026-12-13, `main-rqaht3` `12dcff0` (+ kapatma anahtarı `020ad18`), CI 49043532870; iki-PC/gerçek ağ kriterleri ÇALIŞTIRILMADI ([REVIEW](../REVIEW.md) T009-GC, T009-D1…4)

## Amaç
Ağ koşullarına göre jitter buffer hedefini, Opus profilini/bitrate'ini ve FEC'i uyarlamak; iki makinenin saat kaymasını telafi etmek; oyun pingini korumak için trafiği sınırlı tutmak.

## Kapsam dışı
NAT geçişi ve yeniden bağlanma (T010). DSP/AI (T008). DSCP/QoS (varsayılan kapalı; yalnızca belgelenir).

## Önkoşullar
T007 kabul edilmiş. Taban ölçümleri (T007) mevcut.

## Bağımlı görevler
T007. T012 bunu bekler. T008, T010, T011 ile paralel.

## Yetkili dosyalar/modüller
`crates/sv-jitter/**`, `crates/sv-codec/**`, `crates/sv-dsp-core/**`, `crates/sv-engine/src/adapt.rs`. `sv-net`'e ve `pipeline.rs`'e **yazılmaz**; `Transport` API'si, `EncoderControl` ve `JitterPolicy` kullanılır.

### Kapsam ve sıra kararı (entegratör, 2026-12-12 — bağlayıcı)
Kullanıcı kararı (2026-12-12): Windows PC'ye uzun süre erişim yok; uygulama önce tamamlanır, gerçek cihaz/iki-PC testleri sonra topluca yapılır ve ona göre ayar çekilir. Bu yüzden "T007 kabul edilmiş" önkoşulu **kaldırıldı** (plan sapması).
- Kabul: kod + CI (tohumlu bozma matrisi, sahte saat). İki-PC kriterleri (60 dk kayma, `clumsy` dinleme, gerçek tel bitrate) **T009-GC** olarak kullanıcıya kalır; `ÇALIŞTIRILMADI` yazılır.
- Kayma denetleyicisinin "gerçek iki-makine verisiyle ayarı" yapılamaz: yalnız benzetimle sağlamlık gösterilir, katsayılar bir ayar noktasında toplanır (sonradan kolay değişsin).
- ViSQOL yok (araç/veri yok): eşik önerisi yalnız sentetik SI-SDR / PLC oranı üzerinden; gerçek konuşma eşiği T009-GC.
- Spike'lar (neteq, DRED): yalnız scratch dizininde, depoya bağımlılık **eklenmez**; `Cargo.lock` değişmemeli. Sonuç rapora.
- Ek yetkili dosya: `crates/sv-engine/tests/**` (yalnız yeni uyarlama testleri). `crates/sv-app/src/**` yalnız politika fabrikasının bağlanması için (tek çağrı); T011 de `sv-app`'e yazdığından bu bağlama **entegratör sırasıyla** yapılır: implementer diff önerir, uygulamaz.

## İlgili ADR
[004](../adr/ADR-004-codec.md), [006](../adr/ADR-006-jitter-ve-saat.md), [001](../adr/ADR-001-transport.md); [ARCHITECTURE §7](../ARCHITECTURE.md)

## Beklenen davranış ve arayüz sözleşmesi
- **Girdiler:** `PathStats` (rtt − min_rtt = kuyruk gecikmesi sinyali; kayıp farkı), karşıdan gelen alıcı raporu (kayıp, geç paket, jitter, tampon derinliği), gerçek bayt/s.
- **Uyarlamalı jitter hedefi:** varış jitter'ının yüzdeliğinden; 20–200 ms sınır; büyütme hızlı, küçültme yavaş; küçültürken sessizlikte frame atma ya da hızlandırma, büyütürken yavaşlatma/PLC genişletme.
- **Bitrate/profil:** `Kalite` ↔ `Dayanıklı` geçişi ve 64 → 48 → 32 → 24 kbps kademeleri; kayıp birkaç %'yi geçince FEC + `packet_loss_perc`; iniş hızlı, çıkış yavaş; histerezis ve asgari bekleme süresi.
- **Kayma:** T003 PI denetleyicisinin gerçek iki-makine verisiyle ayarı.
- Eski ses paketi yeniden gönderilmez; kuyruklar sınırlı kalır.
- **Zaman kutulu spike'lar (her biri ≤1 gün):** (1) `neteq` crate'i MSVC'de derlenir mi ve harici Opus çözücüyle beslenebilir mi; (2) DRED/Deep PLC/OSCE — `opusic-sys` feature'ları, ağırlık gömme, sarmalayıcı erişimi. Sonuç benimse/benimseme önerisi olarak raporlanır.
- İsteğe bağlı "Düşük gecikme" profili (10 ms frame, küçük tampon) yalnızca öneri olarak değerlendirilir.

## Devir ekleri (2026-12-07, bağlayıcı — T003/T005 incelemelerinden)
- **Frame süresi değişimi (T005-D6):** alıcıdaki 200 ms şerit beklemesi yüzünden frame süresi/profil değişimleri **≥1 s aralıklı** yapılır; testte değişim başına kayıp ≤ bir jitter hedefi. `rx_frame_switch_silence_frames` izlenir.
- **Jitter (T003-D1, D3, D5):** yüksek kayıpta hedefe geri çekme; "gelecek" sıra numaralı paketle öne itilmeye karşı önlem; halka taraması ve +1 frame atma.
- Politika `set_jitter_policy_factory` genişleme noktasından bağlanır; `pipeline.rs`'e yazılmaz. T004-D5 (sabit pencereli tıkanıklık denetleyicisi) burada değerlendirilir.

## Güvenlik / gerçek zamanlı sınırlar
Karşıdan gelen rapor güvenilmeyen girdidir: değerler sınırlandırılır, kötü niyetli eş bitrate'i sınır dışına ya da tamponu sınırsız büyümeye itemez. Uyarlama kararları RT dışı thread'de; pipeline'a yalnızca atomik/komutla iletilir.

## Testler ve ölçüm yöntemi
[TEST_PLAN §4](../TEST_PLAN.md) bozma matrisi, CI'da tohumlu ve sahte saatle. İki PC'de 60 dk kayma testi. `clumsy` ile elle dinleme (bilgi amaçlı). ViSQOL/SI-SDR alt eşikleri bu görevde taban ölçümünden **sayıyla sabitlenir** ve TEST_PLAN'a önerilir.

## Kabul kriterleri
- [ ] %1/3/5/10 rastgele ve burst kayıpta PLC oranı ≤ enjekte kayıp + 1 puan; FEC açıkken daha düşük (sayılarla).
- [ ] Underrun 0; hiçbir kuyruk yapılandırılmış sınırını aşmıyor (iddia testleri).
- [ ] Bozma kalkınca bitrate toparlanmaya başlıyor: ≈30 s'den kısa bozulmadan sonra ≤5 s; uzun darboğazdan sonra ≤ `up_hold_max_ms` (16 s) + 3 s; salınım yok (histerezis testi). *(Entegratör kararı 2026-12-12, plan sapması — gerekçe [REVIEW](../REVIEW.md) T009 O3.)*
- [ ] 60 dk iki-PC testinde jitter buffer derinliği hedefin ±10 ms içinde.
- [ ] Ölçülen tel bitrate her profilde raporlandı; oyun pingine etkisi için T013'e girdi sağlandı.
- [ ] ViSQOL/SI-SDR alt eşik önerisi sayıyla teslim edildi.
- [ ] neteq ve DRED spike sonuçları raporda.

## Reviewer checklist
- Uyarlama döngüsü kararsız (salınan) olabilir mi? Kötü niyetli rapora karşı sınırlar var mı?
- FEC açılırken profil gerçekten SILK/hybrid mi (TOC ile kanıt)?
- Tampon küçültme duyulabilir artefakt üretiyor mu (test/ölçüm)?
- `sv-net` ya da `pipeline.rs`'e yazılmış mı?

## Geri alma yöntemi
[README](README.md). Uyarlama bir ayarla kapatılıp T003'ün sabit davranışına dönülebilir.

## Rapor formatı
[README](README.md) + bozma matrisi sonuç tablosu.
