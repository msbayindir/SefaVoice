# SefaVoice — güvenlik

Tehdit modeli, kimlik doğrulama, gizlilik, NAT/relay riskleri ve güvenlik testleri. Protokolün bayt düzeyindeki tarifi ve test vektörleri T004'te yazılır. El sıkışma ayrıntısı: [ARCHITECTURE §4](ARCHITECTURE.md). Kararlar: [ADR-001](adr/ADR-001-transport.md), [ADR-002](adr/ADR-002-baglanti-ve-davet.md), [ADR-008](adr/ADR-008-guvenlik-ve-kimlik.md), [ADR-009](adr/ADR-009-paketleme.md), [ADR-010](adr/ADR-010-log-ve-hata.md).

> **Durum (2026-12-21):** bu belgedeki önlemler uygulanmıştır ve otomatik testlerle doğrulanır (TLS 1.3 + anahtar sabitleme, davet/yanıt kodları, SAS, gizli depo, redakte tipler, STUN onayı; test adları [REVIEW.md](REVIEW.md) içinde). **Doğrulanmayanlar:** bağımsız profesyonel güvenlik denetimi yapılmadı; fuzz hedefleri (7 adet) CI'da koşmaz ve ≥ 1 saatlik koşu bağımsız doğrulanmadı; gizli deponun gerçek cihaz testi yok; ikililer imzasız.
>
> **Kullanıcıya verilebilen garantiler ve sınırlar:** ses yalnız iki bilgisayar arasında şifreli gider ve hiçbir sunucudan geçmez; hesap, telemetri, ses kaydı yok. Sınırlar: (1) karşı taraf IP adresini öğrenir (P2P'nin doğası); (2) STUN açıkken sunucu IP adresini ve sorgu zamanını görür — ayrı evler arasında STUN çoğunlukla gerekir; (3) davet/yanıt/adres kodları ağ adreslerini (ev içi adresler dahil) taşır; (4) ilk eşleşmenin güvenliği kullanıcıların dört kelimeyi gerçekten karşılaştırmasına bağlıdır; (5) SHA-256 listesi yayıncı kimliğini kanıtlamaz.
>
> **İlk eşleşmede ses:** geçici (SAS onayı bekleyen) bağlantıda ses hattı çalışır. T022'ye kadar mikrofon bu sürede açıktı; T022 ile mikrofon varsayılan kapalıdır ve yalnız penceredeki "basılı tut, konuş" düğmesi basılıyken, pencere öndeyken ve basış başına en çok 30 sn açılır; genel bas-konuş tuşu bu sürede ses göndermez; karşılıklı onaydan sonra kullanıcının kendi sustur/bas-konuş tercihleri geçerli olur ([görev](tasks/T022-ilk-eslesmede-mikrofon.md)). Uygulandı ve bağımsız denetimden geçti ([REVIEW.md](REVIEW.md) T022); gerçek cihazda elle test ÇALIŞTIRILMADI.

## 1. Güvenlik hedefleri
- Yalnızca iki yetkili kullanıcı konuşabilir; aynı anda en çok **1 sabitlenmiş eş**.
- Tüm ses ve kontrol trafiği uçtan uca şifreli ve kimliği doğrulanmış (QUIC / TLS 1.3).
- Kendi kriptografimiz yok: rustls + ring, HMAC-SHA256, TLS exporter.
- Varsayılan durumda **sıfır** dış ağ isteği; telemetri ve ses kaydı yok.
- Uygulama sistem/ağ ayarını (firewall, UPnP, modem) izinsiz değiştirmez.

## 2. Varlıklar ve güven sınırları
| Varlık | Nerede | Koruma |
|---|---|---|
| Ed25519 kimlik özel anahtarı | DPAPI (CurrentUser) korumalı dosya, `sv-secrets` | Kullanıcıya bağlı şifreleme + bütünlük |
| Sabitlenmiş eş kaydı | Aynı DPAPI dosyası | Elle ekleme yapılamaz |
| Eşin son bilinen adresleri (en çok 4; kullanıcı onayı 2026-12-07) | Aynı DPAPI dosyası (kayıt v3 — T016-B'den beri adres başına "son kanıt" zamanı da tutulur; v1/v2 okunur, hep v3 yazılır) | Loglanmaz; "eşi unut", kimlik yenileme ve eş değişimi siler. Aynı Windows kullanıcısı altındaki yazılım okuyabilir (#11 ile aynı sınır) → eşin IP geçmişi açığa çıkar |
| Davet sırrı (16 B) | Yalnızca bellek | 5 dk ömür, tek katılımcı anahtarına bağlanır, yeniden başlatmada yok olur |
| Ses içeriği | Yalnızca bellek, aktarımda TLS | Diske yazılmaz |
| Ayarlar | `%APPDATA%\SefaVoice` | Sır içermez. Taşınabilir kipte (exe yanında `SefaVoice.portable`) yalnız **sır içermeyen** dosyalar `SefaVoice-data\` altına taşınır; `secrets.bin` (kimlik anahtarı, sabitlenmiş eş, son adresler) her zaman `%APPDATA%\SefaVoice` altında kalır (T011 O3, 2026-12-12) |

**Güven çıpası:** davetin paylaşıldığı bant dışı kanal (ör. WhatsApp) ve kardeşlerin birbirinin sesini tanıması. Bu açıkça kullanıcıya söylenir.

## 3. Tehdit modeli
| # | Tehdit | Saldırgan | Önlem | Artık risk |
|---|---|---|---|---|
| 1 | Davet kanalında MITM (host anahtarını değiştirme) | Kanalı değiştirebilen | Zorunlu çift taraflı SAS onayı olmadan sabitleme yok; MITM'de iki bacağın exporter'ı farklı → SAS kelimeleri farklı çıkar | Kullanıcılar kelimeleri karşılaştırmadan onaylarsa |
| 2 | Daveti ilk okuyan (pano geçmişi, bildirim önizlemesi, ekran paylaşımı) | Daveti gören | Geçici eşleşme; SAS onayı; gerçek katılımcıda "davet zaten kullanılmış" hatası; 5 dk ömür; host iptali; pano hariç tutma bayrakları | Saldırgan SAS'ı eşleşen kelimelerle geçebilir — ele veren sesin tanınmamasıdır |
| 3 | Sahte / süresi geçmiş / tekrar oynatılan davet | Ağdaki herhangi biri | Son kullanma, tek kullanım, bellekte tutma, oturum kimliği MAC'te | — |
| 4 | Auth'un başka bağlantıda tekrarı | Ağ gözlemcisi | TLS exporter kanal bağlaması | — |
| 5 | Üçüncü kişi bağlanması | İnternetteki herhangi biri | Sabitlenmiş kipte iki rolde TLS düzeyinde ret; etkin eş yerinden edilemez | — |
| 6 | LAN saldırganı / mDNS sahteciliği | Aynı ağdaki cihaz | mDNS yalnızca adres verir, karar anahtarda; yayın yalnızca hosting sırasında ve tanınmaz adla | LAN'da varlık sızıntısı hosting süresince |
| 7 | Bozuk / aşırı büyük paket | Kimliği doğrulanmış veya doğrulanmamış eş | Uzunluk ve aralık denetimleri; ≤1 KiB kontrol mesajı; ≤1275 B Opus; fuzz | Ayrıştırıcı hataları |
| 8 | Açık UDP portuna sel, yükseltme, bekleyen yuva işgali | İnternetteki herhangi biri | Adresi doğrulanmamış Initial'a kovadan bağımsız durumsuz QUIC Retry; token bucket (10/s) yalnız doğrulanmış gelenlere; **kaynak öneki** (IPv4 adresi, IPv6 /64) başına 1 bekleyen el sıkışma ve 1 Auth adayı; ≤4 bekleyen el sıkışma, havuz doluyken ≥500 ms yaşlı en eski bekleyen başka önekten gelen lehine çıkarılır; Auth zaman aşımı; kısa dinleme penceresi (T004) | Hacimsel DoS ev bağlantısını doldurabilir. Gerçek (doğrulanmış) adresli saldırgan >10/s ile küresel kovayı tüketip yeni bağlantıları geciktirebilir — adresi bellidir, engellenebilir. 500 ms'den uzun süren meşru el sıkışma saldırı altında çıkarılıp yeniden denemeye düşebilir. Davet kipinde Auth alt süresi 2 s; Auth adayı havuzu 2 ve aynı çıkarma kuralına tabi: ≈4 doğrulanmış el sıkışma/s ile iki yuvayı 500 ms'den genç tutan saldırgan meşru katılımcıyı olasılıksal olarak geciktirebilir (kilitleyemez). Hatalı Auth sonrası kapanış beklemesindeki (≤2 s) bağlantıları yalnız kova sınırlar (≈20–30). Süren görüşme etkilenmez. |
| 9 | 0-RTT tekrar saldırısı / oturum sürdürme karışıklığı | Ağ gözlemcisi | 0-RTT, early data ve biletler kapalı | — |
| 10 | Sürüm düşürme | Aktif ağ saldırganı | Yalnızca TLS 1.3; ALPN zorunlu; ana sürüm uyuşmazlığı ret | — |
| 11 | Kimlik anahtarının çalınması | Aynı Windows kullanıcısı altında kötü amaçlı yazılım | DPAPI | **Önlenemez**; "Kimliğimi yenile" + karşı tarafta "Eşi unut" |
| 12 | Eş kaydının kurcalanması | Yerel saldırgan | Kayıt DPAPI blobu içinde | #11 ile aynı; kayıt eşin son adreslerini de içerir (adres ifşası/yönlendirme) |
| 13 | DLL arama sırası ele geçirme | İndirilenler klasörüne DLL koyan | `/DEPENDENTLOADFLAG:0x800`, `SetDefaultDllDirectories` | — |
| 14 | Kötü amaçlı model dosyası | Taşınabilir klasörü değiştiren | SHA-256 özeti ikilide; uyuşmazlıkta yüklenmez | — |
| 15 | Yükseltilmiş süreçte ağ ayrıştırıcıları | — | Ana süreç asla yükseltilmez | Yükseltilmiş oyunda PTT çalışmayabilir |
| 16 | Tek-örnek IPC'sinin kötüye kullanımı | Yerel süreç | Kullanıcı ACL'li adlandırılmış kanal, uzak istemci reddi, davet metni kabul edilmez, URL işleyici yok | — |
| 17 | Tedarik zinciri | Bağımlılık yazarı / derleme betiği | `Cargo.lock`, `--locked`, git `rev`, cargo-deny kaynak beyaz listesi, `build.rs` ağ erişimi incelemesi, cargo-audit | Tek bakımcılı crate'ler (`sonora`) |
| 18 | Loglardan sır sızması | Logları gören | Hiçbir düzeyde sır/anahtar/davet/IP yok; redakte eden tipler; panik kancası; minidump yok | Windows WER döküm ayarları kullanıcıya bağlı |
| 19 | IP adresi ifşası | Karşı eş, STUN sunucusu | Doğrudan P2P'de eş IP'yi görür (belgelenir); STUN varsayılan kapalı ve açılırken uyarı | P2P'nin doğası |
| 20 | Genel tuş/fare olaylarının gözlenmesi (bas-konuş ve kısayollar; Windows: düşük düzey kanca, macOS: yalnız dinleyen `CGEventTap` — T018) | Uygulamanın kendisi (hata) / logları ya da bellek dökümünü gören | Yalnız **atanmış** tuşlar eşleştirilir; karakter/metin hiç okunmaz; tuş kodu hiçbir log, tanılama ya da `Debug` çıktısına yazılmaz; olaylar değiştirilmez ve engellenmez; hiçbir tuş atanmamışsa dinleme kurulmaz; macOS'ta "Girdi İzleme" izni yalnız kullanıcının düğmeye basmasıyla istenir; dinleme koparsa basılı tuşlar bırakılmış sayılır | İzin verildiğinde işletim sistemi uygulamaya tüm tuş olaylarını teslim eder — korumayı kod sağlar, işletim sistemi değil; macOS davranışları (izin, tuş kodları, parola alanları) gerçek cihazda DOĞRULANMADI |

> **IPv6 açıkken (T024; ayar varsayılan kapalı) — artık riskler:** (a) ikinci bir UDP soketi dinler; aynı kapı, bütçe ve güven denetimlerinden geçer, ama quinn'in uç nokta başına sınırları iki katına çıkar (16 → 32 gelen el sıkışma, 64 → 128 KiB tampon). (b) Kaynak sınırı IPv6'da /64 başınadır; daha geniş bir öneki (/56, /48) denetleyen tek saldırgan birçok kaynak gibi görünüp bekleyen yuvaları doldurabilir (genel 10/sn kova ve en eskiyi çıkarma sürer). (c) IPv6'da NAT yoktur: "Hazır bekle" açıkken port doğrudan erişilebilir bir adreste sürekli dinler. (d) Oluşturulan kodlar bu cihazın IPv6 adresini taşır. Gerçek IPv6 ağında elle test ÇALIŞTIRILMADI.

## 4. Kimlik doğrulama özeti
1. **TLS:** iki yönde özel doğrulayıcı — SPKI sabit-zamanlı karşılaştırma, imza doğrulaması rustls sağlayıcısına devredilir, yalnızca Ed25519, TLS 1.2 her zaman hata.
2. **Davet kipinde yetki:** `HMAC-SHA256(davet_sırrı, sürüm ‖ roller ‖ iki açık anahtar ‖ oturum kimliği ‖ exporter)`; sabit-zamanlı doğrulama; bağlantı başına tek deneme; hatalı etiket bağlantıyı kapatır ve sayılır. **Hatalı denemeler daveti yakmaz** (T004 incelemesi, 2026-12-07: 128 bit sır kaba kuvvete kapalıdır; yakma yalnızca portu bilen bir yabancıya meşru daveti iptal ettirme gücü veriyordu). Davet yalnız süre dolması, iptal ya da başarılı kullanımla biter; Auth bekleyen aday sayısı kaynak öneki (IPv4 adresi, IPv6 /64) başına 1 ile sınırlıdır. Artık risk (kabul): yabancı Auth yuvalarını kısa süre meşgul edip katılımcıyı geciktirebilir.
3. **Eşleşme:** Auth sonrası eş *geçici*; iki kullanıcı SAS'ı (≥4 kelime, 2048'lik liste, ayrı exporter etiketi) onaylayınca sabitlenir.
4. **Sonraki bağlantılar:** Auth yok; yalnızca iki yönde sabitlenmiş anahtar eşleşmesi.

## 5. İptal ve kurtarma
| Durum | Yapılacak |
|---|---|
| Davet yanlış kişiye gitti | Host daveti iptal eder; uygulamayı kapatmak da geçersiz kılar |
| Yanlış kişiyle eşleşildi / cihaz kayboldu | "Eşi unut": sabitleme silinir, etkin görüşme biter, yeniden bağlanma durur |
| Kendi anahtarından şüphe | "Kimliğimi yenile": yeni anahtar; yeniden eşleşme gerekir |
| Eş değiştirmek | Tek eş sınırı; değiştirme açık UI onayı ister |
| Klasör başka PC'ye taşındı | DPAPI blobu açılmaz → yeni kimlik + yeniden eşleşme |

- **Tek taraflı sabitleme (T006 incelemesi, 2026-12-07):** eşleşmede bir taraf onaylayıp anahtarı sabitler, karşı tarafın onay iletisi bağlantı koptuğu için ya da 120 s'lik eşleşme zaman aşımı tam o anda dolduğu için ulaşmazsa diğer taraf sabitlemez. Sonuç: sabitleyen taraf sonraki aramada bağlanamaz, 60 s sonra "yeni davet gerekli" görür; yeni davetle eşleşme durumu toparlar. Güven düşmesi ya da kalıcı kilitlenme yoktur; kullanıcıya etkisi bir kez daha davet göndermektir.

**Saklanan eş adresleri (T006-O3):** dinamik IP başkasına geçmiş olabilir; açılışta saklanan en çok 4 adrese QUIC el sıkışması gönderilir. Karşıdaki uç eşin sabitlenmiş anahtarını kanıtlayamazsa TLS düzeyinde reddedilir — ses ya da kimlik sızmaz, ancak o adres bizim IP'mizi ve bir bağlantı denemesini görür. Kabul edilen artık risk; "eşi unut" adresleri siler.

**Sürüm geri dönüşü:** (T016-B'den beri aynı kural v3 için de geçerlidir: T016-B içeren bir sürüm oturum başlatınca kaydı v3'e taşır; daha eski bir sürüm v3'ü okuyamaz ve yeni sürüme dönülene kadar oturum başlatamaz — veri silinmez.) Kayıt biçimi v2'ye (adresli) yükseldikten sonra eski bir sürüm çalıştırılırsa kayıt "okunamadı" görünür; eski sürüm dosyayı kendiliğinden **silmez/üzerine yazmaz** (kullanıcı "kimliğimi yenile" demedikçe). Yeni sürüme dönünce kayıt aynen açılır. Eski pakete dönülmesi önerilmez.

## 6. NAT, STUN, relay ve UPnP riskleri
- **STUN (isteğe bağlı, kapalı):** sunucu kamu IP'nizi ve kullanım zamanınızı görür; yanıtlar kimliksizdir ama yalnızca aday listesini etkiler, kararı anahtar verir.
- **Relay (yalnızca belge):** relay trafiği çözemez (uçtan uca TLS) ama meta veriyi (kim, ne zaman, ne kadar) görür ve kullanılabilirliği kontrol eder.
- **UPnP (isteğe bağlı, her seferinde onay):** tek UDP portu, sınırlı kira süresi, çıkışta silinir. Modemde açık port dış dünyaya dinleyici demektir.
- **Overlay (Tailscale vb.):** üçüncü taraf koordinasyon sunucusuna bağımlılık getirir; kullanıcının bilinçli tercihidir.
- **Çift CGNAT:** doğrudan bağlantı garanti edilemez; bunu "çözdüğünü" iddia eden hiçbir varsayılan davranış yok.

**T010 notları (2026-12-12):** STUN yanıtı ve eşten gelen aday güncellemeleri güvenilmeyen girdidir. Aday güncellemesi yalnız sabitlenmiş, bağlı eşten kabul edilir, hız sınırlıdır ve adres sınıfına göre süzülür; özel (RFC1918) adresler bilinçli olarak kabul edilir (iki uç aynı LAN'a döndüğünde gerekli) — sabitlenmiş eş, bizi kendi yerel ağımızdaki bir adrese QUIC el sıkışması göndermeye yöneltebilir (sınırlı: en çok 60 s, geri çekilmeli; el sıkışma anahtar kanıtı olmadan ilerlemez). Çift CGNAT yolu ve relay tasarımı: [ADR-002 Ek B](adr/ADR-002-baglanti-ve-davet.md).

## 7. Güvenlik testleri
Tam liste ve geçme kuralları: [TEST_PLAN §Güvenlik](TEST_PLAN.md). Fuzz hedefleri: datagram başlığı, kontrol çerçevesi, davet/yanıt çözücü — hedef başına ≥1 saat, 0 çökme, derlem CI'da regresyon.

## 8. Bilinen sınırlar (dürüst kayıt)
- Aynı kullanıcı hesabında çalışan kötü amaçlı yazılıma karşı koruma yok.
- Davet kanalı ele geçirilmişse ve kullanıcılar SAS'ı karşılaştırmazsa koruma yok.
- İmzasız EXE: SmartScreen uyarısı ve Smart App Control engeli olabilir; kullanıcı ikiliyi SHA-256 ile ikinci kanaldan doğrulamalıdır.
- Hacimsel DoS'a karşı ev bağlantısı korunamaz.

**T016-A notları (2026-12-15):** STUN onayı artık `settings.toml` içinde saklanır (`network.stun_enabled`, sunucu adı redakte tipte; log'a yazılmaz) ve kullanıcı kutuyu kaldırana kadar geçerlidir; onay yokken dış istek sayısı 0'dır (test edilir), onay geri alınınca bekleyen sorgu iptal edilir. Onay varken sorgu yalnız oda açarken, davete katılırken ve eşleşmiş aramada yapılır. Eşten öğrenilen adresler artık gizli depoda **kalıcıdır** (en çok 4 yuva; eşin duyurdukları en çok 2 yuva; o an çalışan adres başta; ayrılmış/belge aralıkları reddedilir; 60 sn'de en çok bir yazma) — T010 notundaki "yalnız bellekte, 60 sn" sınırı bunlar için artık geçerli değildir. Kalan risk: eşleşmiş (kimliği doğrulanmış) eş, bize en çok 2 keyfi genel adres kaydettirip sonraki aramalarda o adreslere QUIC Initial göndertebilir; arama penceresi ve geri çekilme ile sınırlıdır. T016-B'de yalnız el sıkışması tamamlanmış adresler saklanacak/yoklanacak.

**T016-B notları (2026-12-15; uygulandı, bağımsız inceleme tamamlandı — sonuç REVIEW.md'de; iki evde elle test ÇALIŞTIRILMADI):** "Hazır bekle" varsayılan **kapalıdır** ve ayrı bir kullanıcı onayıdır. Açıkken, uygulama açık ve bir eş eşleşmişken: (1) uç nokta boştayken de dinler ama yalnız sabitlenmiş eş anahtarıyla kimlik doğrulayan bağlantıyı kabul eder — dinleme penceresi (ADR-002) buna göre genişlemiştir; (2) 20 sn'de bir, yalnız sabitlenmiş anahtarla el sıkışması **tamamlanmış** ve 14 günden yeni genel adreslere 20 baytlık, yanıt beklenmeyen bir paket gönderilir (biz hiçbir zaman yanıtlamayız → yansıtma/yükseltme vektörü değil; adres log'a yazılmaz); (3) STUN yalnız mevcut STUN onayı da açıksa, hazır bekleme başlarken ve ağ değişiminde bir kez sorulur. Gelen arama **çalar**; iki taraf da kabul etmeden ses yakalanmaz, gönderilmez, çalınmaz; otomatik kabul yoktur. Gizli kayıt biçimi v3'tür (adres başına "son kanıt" zamanı); eski sürüme dönüş desteklenmez. Kalan risk: eşleşmiş eşin cihazı ele geçirilmişse bizi çaldırabilir (5 sn'de en çok bir kez) ve kendi kanıtlı adreslerine 14 gün yoklama gönderilmesine yol açar.

**T016-C notları (2026-12-15; uygulandı ve incelendi — sonuç REVIEW.md'de; iki evde elle test ÇALIŞTIRILMADI):** "Adres kodu" (`SVA1…`) **kimlik doğrulamaz** ve gizli anahtar içermez; davetle aynı adres kümesini taşır (bu bilgisayarın ağ adresleri — yalnız eşleşilen kişiye gönderilmelidir). Yapıştırılan koddan en çok 2 genel + 2 ev içi adres alınır, ayrılmış aralıklar ve kendi adreslerimiz reddedilir; bu adresler yalnız bellekte durur, yalnız kullanıcının başlattığı bir sonraki eşleşmiş aramada (en çok 4 tur = 16 bağlantı denemesi) ve en çok 10 dakika kullanılır; sabitlenmiş anahtarla el sıkışması tamamlanmadan saklanmaz ve yoklanmaz. Kod ve içindeki adresler log'a yazılmaz. STUN onayı kapalıyken kod üretmek hiçbir dış istek yapmaz; açıkken tam bir sorgu yapar. Kalan risk: sahte bir kodu yapıştırmaya ikna edilen kullanıcı, tek aramada en çok 4 adrese QUIC Initial gönderir; kimliği yine sabitlenmiş anahtar belirler. Gelecek tarihli "son kanıt" zamanı (300 sn'den fazla ileride) açılışta kanıtsız sayılıp öyle yazılır; yan etkisi: sistem saati açılışta 300 sn'den fazla gerideyse doğru kanıtlar da kanıtsız olur ve hazır bekleme bir sonraki başarılı görüşmeye kadar yoklama göndermez (güvenli yön). Gelen arama uyarı sesi işletim sisteminin sesidir; uygulamanın ses yolundan geçmez.

**T016-B inceleme 1 sonrası ek (2026-12-15):** kalan riskler — (1) hazır bekleme açıkken dinleyici uygulama açık olduğu sürece açıktır; TLS 1.3 sunucu sertifikasını istemci kimliği doğrulanmadan gönderdiği için ağı tarayan biri uzun ömürlü açık anahtarımızı öğrenebilir (anahtar gizli değildir; el sıkışma kapısı, Retry ve hız/bekleyen sınırları oda açıkkenkiyle aynıdır). (2) Eşin duyurduğu, el sıkışmasıyla kanıtlanmamış en çok 2 adres hâlâ saklanır ve kullanıcının başlattığı aramada denenir; yoklanmaz ve listenin başına geçmez (T016B-D6, kabul edilen risk). (3) İnceleme 1'de bulunan ve düzeltme turunda kapatılacak olanlar: oda açıkken eski sürümlü eşleşmiş eşin kabul beklemeden bağlanabilmesi (T016B-O1) ve v2→v3 taşımanın kanıtsız adresleri yoklanabilir kılması (T016B-O2). (Tarihsel not: bu koşul karşılandı; T016-B sonradan kabul edildi, bkz. STATUS.md).

**`Yüksek` gürültü engelleme (T025) — artık riskler:** (a) 61 yeni paket (DeepFilterNet3 çalıştırıcısı ve tract); model gömülüdür, çalışma zamanında ağ/dosya/süreç kullanılmaz (iki bağımsız kaynak taraması; Windows paketinde `wmic` dizgisi CI'da aranır). (b) `third_party/tract-linalg-0.23.12` yamalı kopyadır; `cargo audit` onu **denetlemez**, güvenlik kayıtları elle izlenir. (c) Çalıştırıcı genç bir paket (ilk sürüm 2026-11); hata/panik durumunda `Hafif`e düşülür. (d) Gerçek Windows'ta süreç başlatılmadığı gözlenmedi (kanıt: kaynak ve ikili dizgi araması).

