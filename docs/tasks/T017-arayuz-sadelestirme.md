# T017 — Arayüzü sadeleştirme ("daha insancıl")

**Durum:** PLANNED (2026-12-14). T016-A birleşince başlar (aynı dosyalar: `sv-app/src/ui.rs`, `app.rs`, `vm/`).

## Amaç
Kullanıcı geri bildirimi (ilk gerçek görüşme, 2026-12-14): "arayüz çok karışık duruyor, daha insancıl olsun". Bugünkü ekran beş sekme ve tek sayfada üst üste teknik alanlar (adres kutuları, STUN sunucusu, port) gösteriyor; ilk kez kullanan kişi ne yapacağını ekrandan anlayamıyor. Hedef: teknik bilgisi olmayan iki kardeş, hiçbir açıklama okumadan eşleşip konuşabilsin.

İlgili ADR: [007](../adr/ADR-007-gui-ve-girdi.md), [002](../adr/ADR-002-baglanti-ve-davet.md), [008](../adr/ADR-008-guvenlik-ve-kimlik.md).

## Tasarım (bağlayıcı ilkeler; ayrıntı yazara bırakılmıştır)
1. **Ana ekran duruma göre tek bir iş gösterir.**
   - *Eşleşme yok:* başlık "Kardeşinle eşleş" + iki büyük seçenek: **"Davet edeceğim"** / **"Bana davet geldi"**. Seçilince adım adım sihirbaz: her ekranda tek iş, üstte "1/3 · 2/3 · 3/3" ilerleme. Davet eden: (1) kodu kopyala ve gönder → (2) gelen yanıt kodunu yapıştır → (3) dört kelimeyi sesli karşılaştır, onayla. Katılan: (1) kodu yapıştır → (2) yanıt kodunu kopyala ve gönder → (3) dört kelime. Sihirbazın başında tek soru: **"Aynı evde misiniz, ayrı evlerde mi?"** — "ayrı evlerde" seçilirse dış adres bulma (STUN) onayı sade bir açıklamayla istenir (ne gönderilir, kime, ses oradan geçmez, sonradan Ayarlar'dan kapatılabilir). Teknik kutu olarak değil, soru olarak.
   - *Eşleşmiş, boşta:* ortada büyük **"Ara"** düğmesi, altında kısa durum ("Kardeşin kayıtlı"). Küçük bağlantılar: "Yeniden eşleş", "Eşleşmeyi sil" (onaylı).
   - *Bağlanıyor:* ne beklendiğini söyleyen tek cümle + "Vazgeç".
   - *Görüşmede:* büyük durum ("Görüşmedesiniz · süre"), bağlantı kalitesi **tek kelime + renkli nokta** (İyi / Orta / Zayıf — istatistiklerden türetilir, eşikler `vm` içinde, testli), büyük düğmeler: **Mikrofonu kapat**, **Sesi kapat**, **Bitir**; seviye çubukları; karşı tarafın mikrofon durumu.
2. **Sekmeler ikiye iner:** "Görüşme" ve "Ayarlar". "Güven", "İstatistik", "Tanılama" Ayarlar'ın altındaki **"Gelişmiş"** bölümüne taşınır (kapalı açılır). Hiçbir işlev silinmez.
3. **Ayarlar gruplanır:** Ses (cihazlar, mikrofon testi, gürültü engelleme — her kip için bir cümlelik sade açıklama), Kısayollar, Genel (bilgisayarla başlat, tepsi), Bağlantı (dış adres bulma onayı), Gelişmiş (adres/port, sunucu, güven, istatistik, tanılama).
4. **Dil:** ana ekranlarda "NAT", "STUN", "IP", "port" geçmez; bunlar yalnız Gelişmiş'te. Her hata iletisi **ne olduğunu ve ne yapılacağını** söyler. Platformda olmayan özellik (Mac'te bas-konuş vb.) gri kutu yerine tek satırlık not olarak gösterilir.
5. **Görünüm:** daha büyük yazı ve boşluk, tek belirgin birincil düğme, tutarlı renkler (yeşil = bağlı, sarı = uyarı, kırmızı = bitir/hata), makul varsayılan pencere boyutu. Yalnız egui stil ayarları; yeni tema/ikon kasası yok.

## T019 — İngilizce arayüz (kullanıcı kararı 2026-12-14; bu görevle birlikte yürür)
Dünyaya açık kaynak tanıtım hedefi için arayüz iki dilli olur: **Türkçe** ve **English**. Tüm kullanıcı metinleri (arayüz, uyarılar, motorun kullanıcıya gösterilen hata/bilgi metinleri, tepsi) tek bir metin tablosundan gelir; koda dağılmış sabit metin kalmaz. Ayar: `ui.language` = otomatik (işletim sistemi dili Türkçe ise Türkçe, değilse İngilizce) / Türkçe / English; Ayarlar → Genel'den değiştirilir, yeniden başlatma gerektirmemesi tercih edilir. Yeni çeviri kasası yok (iki dil için basit tablo yeter). Test: her anahtarın iki dilde de dolu olduğu, yer tutucuların (`{…}`) iki dilde eşleştiği. İngilizce metinler sade ve kısa; güvenlik uyarıları anlam kaybı olmadan çevrilir. `BENIOKU` dosyalarının İngilizce karşılığı (`README.txt`) pakete eklenir. Motor kasasındaki metin sabitleri için gereken değişiklik yazar tarafından raporlanır, entegratör sırasından geçer.

## Ek (2026-12-15) — T016-B/C sonrası kapsam ve entegratör kararları
Görev yazıldıktan sonra eklenen ekranlar da aynı ilkelere girer:
- *Eşleşmiş, boşta:* "Hazır bekle" anahtarı ana ekranda tek satır (açıklaması açılır); "Adres kodu" bölümü kapalı açılan bir **"Arama ulaşmıyor mu?"** yardımının altına iner (iki yapıştırma düğmesi teke iner).
- *Gelen arama:* tek iş: kim arıyor + **Kabul et** / **Reddet**. Kabul yalnız fare tıklamasıyla ve 600 ms gecikmeyle etkinleşir (`ACCEPT_ARM_DELAY`) — korunur. Arayan tarafta "Çalıyor…" + "Vazgeç".
- Otomatik kabul yoktur, seçenek olarak da eklenmez (kullanıcı kararı 2026-12-14).

**T019 metin tablosu (entegratör kararı):**
1. Motor (`sv-engine::session::text`) Türkçe sabitlerini **kararlı anahtar** olarak tutmayı sürdürür; motor dil bilmez, olay türleri değişmez. Motorda izinli tek değişiklik: `text::ALL: &[&str]` listesi + listenin eksiksiz olduğunu kaynak dosyadan sayan bir test. Başka motor/çekirdek değişikliği gerekiyorsa yazar durur ve raporlar.
2. Çeviri `sv-app` içinde yeni `vm/i18n.rs` modülünde: `Lang { Tr, En }`, her uygulama metni için anahtar → (tr, en) tablosu ve motor metinleri için `engine_text(lang, caps, m)` (bugünkü `caps::engine_text` bunun içine alınır; macOS çeşitlemeleri iki dilde de bulunur). Yer tutuculu metinler iki dilde aynı yer tutucuları taşıyan işlevlerdir.
3. Testler: `text::ALL`'daki her metnin İngilizcesi var ve Türkçesinden farklı; hiçbir İngilizce metinde Türkçe'ye özgü harf yok; hiçbir tablo girdisi boş değil; `ui.rs`/`app.rs` içinde Türkçe harf içeren dize sabiti kalmadığını kaynak dosyadan denetleyen test; günlük (log) metinleri kapsam dışı, Türkçe kalabilir.
4. Ayar: `sv-core` `UiSettings.language` (`Auto` varsayılan / `Tr` / `En`), eski ayar dosyası `Auto` olarak okunur, bilinmeyen değer `Auto` + mevcut "düzeltildi" notu (önceden onaylı çekirdek değişikliği; `sv-platform/src/settings_store.rs` dahil). İşletim sistemi dili: Windows `GetUserDefaultLocaleName`, macOS `NSLocale` — yalnız mevcut bağımlılıkların özellik bayraklarıyla; yeni paket gerekirse durup rapor.
5. Dil değişimi yeniden başlatma istemez; görüşme sürerken değiştirilebilir, ses yoluna dokunmaz.
6. T008B-O6, D10, D12, D13 (ertelenen metin düzeltmeleri, [REVIEW](../REVIEW.md)) bu görevle kapatılır; bunlar için `crates/sv-dsp/src/strong.rs` (yalnız `//!` belge satırları) ve `crates/sv-tools/src/bin/call.rs` (yalnız özet satırı adı/yardım metni) yetkilidir.

**Sıra:** T016-C kabul edilmeden başlamaz (aynı dosyalar). İki adımda yürür: önce T019 tablosu (görünüm değişmeden, metinler taşınır — küçük ve denetlenebilir fark), sonra T017 görünümü.

## Kullanıcı kararı (2026-12-19) — hitap
Arayüzdeki **bütün Türkçe metinler "sen" diye hitap eder** (kullanıcı: "hepsi sen olsun"). Eski "siz" metinleri (uygulama tablosu ve motorun kullanıcıya gösterilen metinleri) "sen"e çevrilir; anlam, güvenlik uyarıları ve İngilizce metinler değişmez. T017 incelemesinden sonraki turda uygulanır (motor metinleri için `sv-engine::session::text` sabitlerinin yalnız metni değişir — entegratör onaylı). `BENIOKU` dosyaları da aynı hitaba çevrilir.

## Korunacaklar (inceleme reddi nedeni)
- Güvenlik adımları görünür kalır: davet/yanıt kodunun ağ adresi içerdiği ve yalnız kardeşle paylaşılacağı; dört kelimenin **sesli** karşılaştırılması; eşleşme değiştirme/silme onayları; pano gizliliği.
- Arayüz ses yolunda değildir; gizliyken çizmez; yeniden çizim hızları (odakta 66 ms seviye çubuğu, odak dışında yavaş) kötüleşmez.
- Mantık `vm/` içinde, birim testli; `ui.rs` yalnız çizer. Windows ve macOS aynı tasarımı kullanır (`Caps`).
- STUN varsayılan kapalı; onay yalnız açık kullanıcı eylemiyle.

## Ekran görüntüleri
Bulutta arayüz görülemiyor. İstenen: CI'da ana durumların (eşleşme yok, sihirbaz adımları, boşta, görüşmede, ayarlar) PNG görüntülerini üreten bir test/araç ve bunların CI çıktısı olarak yüklenmesi (ön onaylı: egui sürümüyle uyumlu `egui_kittest` **geliştirme bağımlılığı**, `cargo deny` geçerse). Yapılamıyorsa neden yapılamadığı raporlanır.

## Yetkili dosyalar
`crates/sv-app/src/{ui.rs, app.rs, main.rs (yalnız pencere boyutu/stil), vm/*}`, `crates/sv-app/Cargo.toml` (yalnız ön onaylı geliştirme bağımlılığı), `crates/sv-app/tests/*`, `.github/workflows/ci.yml` (yalnız ekran görüntüsü adımı/çıktısı), `packaging/BENIOKU.txt` ve `packaging/macos/BENIOKU.txt` (adımlar değiştiyse). Motor, ağ, ses kasalarına dokunulmaz (istisnalar: yukarıdaki "Ek" bölümünde sayılanlar).

## Kabul kriterleri
- Yukarıdaki beş ilke uygulanmış; hiçbir işlev kaybolmamış (eski her kontrolün yeni yeri raporda tabloyla).
- Sihirbaz ve bağlantı kalitesi mantığı birim testli; mutasyon örnekleri.
- Tüm kullanıcı metinleri raporda liste hâlinde (sade Türkçe denetimi için).
- Windows/macOS/Linux kapıları yeşil; ekran görüntüleri CI çıktısında (ya da gerekçeli "yapılamadı").

## Elle test (kullanıcı — T017-GC)
İki kardeş, açıklama okumadan sıfırdan eşleşip konuşabiliyor mu; neresi hâlâ kafa karıştırıyor.

## Rapor formatı
[README](README.md).
