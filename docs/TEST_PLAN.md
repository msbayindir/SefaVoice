# SefaVoice — test planı

Birim, entegrasyon, uçtan uca, ağ bozma, kalite, güvenlik ve elle iki-PC testleri. Ölçüm tanımları ve sonuç tabloları: [PERFORMANCE.md](PERFORMANCE.md).

> **Durum (2026-12-21):** otomatik testler yazıldı ve CI'da koşuyor (~1100 test, Windows + macOS). Elle (gerçek cihaz / iki PC) testlerin çoğu **ÇALIŞTIRILMADI**; buradaki eşikler hedeftir. Faz 1 için sadeleştirilmiş gerçek cihaz planı bu dosyanın sonundadır.

## 1. İlkeler
- Testler her görevle birlikte gelir; güvenlik ve performans sona ertelenmez.
- Ses G/Ç `AudioBackend` trait'i ardındadır: CI'da sahte cihaz, gerçek cihaz testleri **elle**.
- Ağ `Transport` trait'i ve tohumlu **bozma katmanı** ardındadır: CI'da deterministik kayıp/gecikme/jitter/yeniden sıralama/çoğaltma/hız sınırı.
- Zaman bağımlı mantık (jitter buffer, uyarlama, yeniden bağlanma) **sahte saatle** test edilir.
- CI sonucu ile gerçek Windows cihaz doğrulaması ayrı raporlanır. GitHub `windows-latest` üzerinde ses cihazı bulunduğu **doğrulanmadı**.

## 2. Katmanlar
| Katman | Kapsam | Nerede |
|---|---|---|
| Birim | Başlık/çerçeve ayrıştırma, davet kodlama, jitter buffer, kayma denetleyici, limiter, resampler sarmalayıcı, uyarlama durum makinesi | Her crate, CI |
| Özellik (property) | Rastgele paket dizilerinde jitter buffer değişmezleri (sınırlı bellek, monoton oynatma) | `sv-jitter`, CI |
| Fuzz | Datagram başlığı, kontrol çerçevesi, davet/yanıt çözücü | `cargo-fuzz`; ≥1 saat/hedef, derlem CI'da |
| Entegrasyon | İki uç nokta süreç içinde, sahte ses + bozma katmanı; el sıkışma, Auth, eşleşme, yeniden bağlanma | `sv-net`, `sv-engine`, CI |
| Uçtan uca (sentetik) | Dosyadan ses → TX → QUIC (loopback) → RX → dosyaya; kalite metrikleri | `sv-tools`, CI |
| Elle — tek PC | Mikrofon → kulaklık loopback, cihaz çıkar/tak, uyku | Geliştirici/kullanıcı |
| Elle — iki PC | LAN ve internet görüşmesi, gecikme, oyun etkisi, soak | Kullanıcı ([tasks/T014](tasks/T014-iki-pc-kabul.md)) |

## 3. Kabul eşikleri
Her kayıtta: donanım, Windows sürümü, ses cihazı, model sürümü, ağ koşulu, yöntem.

| Alan | Ölçüt | Yöntem / geçme kuralı | Görev |
|---|---|---|---|
| RT güvenliği | Callback'te 0 allocation; 60 dk oyun yükünde 0 underrun/overrun | `assert_no_alloc`; `DATA_DISCONTINUITY` sayacı + callback süre histogramı | T002, T005, T013 |
| DSP/AI | Frame süresi p99 < frame periyodunun %50'si, iki PC'de | Uygulama içi histogram; deadline miss sayısı | T008 |
| Kayma | Jitter buffer derinliği 60 dk boyunca hedefin ±10 ms içinde | Saniyede 1 örnek log | T009 |
| Gecikme | Ağızdan-kulağa medyan: geçme ≤140 ms + ağ tek yön; esnek hedef ≤100 ms + ağ tek yön | Fiziksel click yöntemi (§6), ≥20 tekrar | T007, T014 |
| Ağ dayanıklılığı | %1/3/5/10 rastgele ve burst kayıpta: PLC ile üretilen frame oranı ≤ enjekte kayıp + 1 puan; underrun 0; kuyruklar sınırını aşmaz; bozma kalkınca 5 s içinde bitrate toparlanmaya başlar | Bozma katmanı + sayaç iddiaları. ViSQOL/SI-SDR alt eşikleri **TANIMSIZ** — T009'da taban ölçümünden sonra sabitlenir | T009 |
| Oyun | Ping ve FPS medyan farkı ≤ gürültü tabanı | Koşul başına ≥5 koşu (kapalı / açık-sessiz / açık-konuşuyor) + A/A koşularından gürültü tabanı; PresentMon; aynı sunucu/harita | T013 |
| UI boşta | Gizliyken 5 dk'da tek çekirdeğin <%0.2'si; GPU etkinliği yok | PerfMon/ETW | T012 |
| Toparlanma | Cihaz çıkarma / uyku / Wi-Fi geçişinde olay anından sesin dönmesine <5 s | Motor durum logu zaman damgaları | T011 |
| Trafik | Ölçülen bayt/s, tahminin ±%15'i içinde; varsayılanda sıfır dış istek | Uygulama sayaçları + pktmon/Wireshark | T005, T007 |
| Kalite | AI adayı varsayılan olur ancak: kör A/B'de 2 dinleyici × ≥10 klip çiftinde `Hafif`e karşı ≥%70 tercih/eşit, hiçbir klip "robotik" işaretlenmemiş, küme ortalamasında SI-SDR `Hafif`ten düşük değil, deadline iki PC'de geçiyor | §5 | T008 |
| Soak | ≥3 saat görüşmede bellek büyümesi <10 MB, çökme yok, temiz kapanış | Süreç sayaçları | T014 |

## 4. Ağ bozma matrisi
| Senaryo | Değerler |
|---|---|
| Rastgele kayıp | %0, 1, 3, 5, 10 |
| Burst kayıp | Gilbert-Elliott: ortalama %3 ve %10, burst uzunluğu 3–8 paket |
| Gecikme / jitter | 20 ms ±5, 50 ms ±30, 200 ms ±50 |
| Yeniden sıralama / çoğaltma | %1, %5 |
| Hız sınırı | 128 kbps, 64 kbps uplink |
| Kopma | 2 s, 10 s, 70 s (yeniden bağlanma penceresinin içi ve dışı) |
| Arayüz değişimi | Wi-Fi ↔ Ethernet (elle) |
| Bağlantı türü | LAN, IPv4 + port yönlendirme, IPv6, cone NAT çifti, CGNAT (uygun olan) |

CI'da tohumlu bozma katmanı; elle `clumsy` 0.3 (yönetici ister) veya Linux `tc netem` yönlendirici.

## 5. Ses kalitesi değerlendirmesi
- **Küme:** eşleştirilmiş temiz/gürültülü 48 kHz konuşma. Gürültüler: fan, mekanik klavye, fare tıkı, 50 Hz ve harmonikleri, impuls/click, clipping, oyun sesi sızıntısı. Ek olarak iki kardeşin kendi mikrofonlarıyla kayıtlar.
- **Metrikler:** SI-SDR, STOI, ViSQOL, DNSMOS. NISQA ağırlıkları ticari olmayan lisanslı → yalnızca iç değerlendirme. PESQ'nin lisans koşulları **doğrulanmadı** → kullanılmaz ya da kullanılmadan önce doğrulanır.
- **Dinleme:** kör A/B, iki dinleyici, ≥10 klip çifti; her klip için tercih + "robotik / ünsüz kaybı / pompalama" işaretleri.
- **Karşılaştırılanlar:** `Ham`, `Hafif` (sonora NS, nnnoiseless), AI adayları; zincir sırası; AEC açık/kapalı; AGC ayarları; Opus Kalite ↔ Dayanıklı.
- Farklı veri kümelerindeki yayınlanmış puanlar eşdeğer sayılmaz; yalnızca aynı kümede ölçülenler karşılaştırılır.

## 6. Ağızdan-kulağa gecikme (fiziksel yöntem)
1. İki PC, iki ayrı oda ya da biri kulaklıkla.
2. Üçüncü bir kayıt cihazının (telefon) mikrofonu hem kaynak sesi (click/el çırpma) hem de uzak PC'nin kulaklığını duyacak konumda.
3. Kaynakta click üret; kayıtta iki tepe arasındaki farkı ölç (Audacity).
4. ≥20 tekrar; medyan ve yayılım raporlanır.
5. **Kalibrasyon:** bozma katmanıyla 0/50/100 ms ek gecikme enjekte edilir; ölçülen farkın enjekte edileni izlediği doğrulanır.
Ağ RTT'si ağızdan-kulağa gecikme olarak **raporlanmaz**.

## 7. Güvenlik testleri
| Test | Beklenen |
|---|---|
| Doğru anahtar + bozuk CertificateVerify imzası | El sıkışma reddi |
| RSA/ECDSA sertifikası; TLS 1.2 denemesi; ALPN uyuşmazlığı | Ret |
| 0-RTT / early data; oturum bileti | Reddedilir / hiç verilmez |
| Auth'un başka bağlantıda tekrarı | Ret |
| Eşzamanlı iki farklı katılımcı | Tam biri kabul edilir |
| Eşzamanlı çift arama (çapraz bağlantı) | Tam bir bağlantı kalır, Auth tam bir kez etkili |
| Kullanılmış / süresi geçmiş / yeniden başlatma sonrası davet | Ret; katılımcıda açık hata |
| Auth öncesi datagram | Atılır |
| Stream sayısı, pencere, mesaj boyutu ve hızı sınırları | Aşımda bağlantı kapanır |
| El sıkışma seli | Bellek/CPU sabit sınırın altında (**sınır değerleri T004'te sabitlenir**) |
| Bekleyen yuva işgali | Meşru yeniden bağlantı yine başarılı |
| MITM düzeneği | İki tarafta SAS kelimeleri farklı |
| Sabitlenmiş kipte yabancı anahtar | TLS düzeyinde ret; etkin görüşme etkilenmez |
| Eşi unut / kimliği yenile | Eski anahtarla bağlantı reddi |
| Tek tarafın adresi değişti | 60 s içinde yeniden bağlanır |
| mDNS paket içeriği | Makine/kullanıcı adı ve anahtar yok; hosting dışında yayın yok |
| Sıfır çıkış | Varsayılan ayarlarda eş dışında hiçbir hedefe paket yok (paket yakalama) |
| Log kanarya taraması | Enjekte edilen sahte sır/anahtar/davet/IP hiçbir logda yok |
| Pano | Hariç tutma biçimleri ayarlı |
| DLL yükleme | EXE klasöründen DLL yüklenmez (Process Monitor) |
| Model özeti uyuşmazlığı | Model yüklenmez, `Hafif` kip |
| Bağımlılık ve lisans | `cargo audit` ve `cargo deny check` temiz; model lisansları dağıtım klasöründe |

## 8. Dayanıklılık (elle)
USB kulaklık çıkar/tak; Bluetooth kulaklık bağlan/kop; varsayılan cihaz değiştir; uyku/uyanma; Wi-Fi ↔ Ethernet; modem yeniden başlatma; uygulamayı görev yöneticisinden sonlandırma ve yeniden açma; birkaç saatlik görüşme.

## 9. CI
```
cargo fmt --all -- --check
cargo check --workspace --locked
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
cargo build --release --locked
cargo deny check
cargo audit
```
Actions SHA ile sabitlenir, `permissions: read-all`. Gerçek cihaz gerektiren testler `#[ignore]` + ayrı elle koşu talimatıyla işaretlenir.

## 10. Kıyas
Mumble (varsayılan: Opus 40 kbps, 20 ms) aynı donanım ve ağda gecikme ve kalite referansı olarak ölçülür. Kıyas yapılmadan başka bir üründen iyi olunduğu iddia edilmez.


## 11. Faz 1 gerçek cihaz testi (iki kişi, masrafsız)

Bu bölüm sade dille yazılmıştır; iki kullanıcı kendi başına uygular. Hiçbiri henüz **ÇALIŞTIRILMADI**. Sonuçlar aşağıdaki tabloya yazılır; fotoğraf çekilirse içinde **kod, IP adresi, kullanıcı ya da cihaz adı görünmemelidir**. İki taraf da **aynı paketi** kullanır.

**Başlamadan bir kez not edin (tablonun üstüne):** tarih · paketin alındığı koşu numarası · her bilgisayar için: işlemci, Windows/macOS sürümü, kulaklık ve mikrofon (USB / 3,5 mm / Bluetooth), internet türü (fiber/DSL/mobil).

| No | Test | Nasıl yapılır | Ne beklenir |
|---|---|---|---|
| 1 | İlk eşleşme | İkiniz de Ayarlar → Gelişmiş'ten kayıtlı kişiyi unutun, sonra baştan eşleşin ("Ayrı evlerdeyiz"). Süreyi ve takıldığınız yeri not edin. | Kodlar alınıp verilir, dört kelime görünür, onaydan sonra "kayıtlı" olur |
| 2 | Mikrofon gizliliği (T022) | Dört kelime ekranında düğmeye **basmadan** konuşun; sonra basılı tutup konuşun; bırakın; basılıyken başka pencereye geçin. | Basmadan: karşı taraf **duymaz**. Basılıyken duyar. Bırakınca ve pencere değişince kesilir. Onaydan sonra normal konuşma. |
| 3 | Tek tuşla arama | Biri "Hazır bekle"yi açar, diğeri "Ara"ya basar. 3 kez, iki yönde. | Bip çalar, Kabul'e basınca ses başlar; kod gerekmez |
| 4 | Hazır bekle | "Hazır bekle" açıkken uygulamayı 1 saat açık bırakın, sonra aratın. Bir de bilgisayar yeniden başladıktan sonra deneyin. | Arama yine ulaşır. Ulaşmazsa "Arama ulaşmıyor mu?" → adres kodu ile deneyin ve not edin |
| 5 | Gürültü engelleme | Sırayla Ham, Hafif, Güçlü: konuşmazken ve konuşurken klavyeye/fareye basın; karşı taraf 1–5 arası puan versin (tuş sesi ne kadar geliyor, ses doğal mı, kelime başı yutuluyor mu). | Güçlü'de konuşmazken tuş sesi belirgin azalır; ses doğal kalır |
| 6 | İki saatlik oyun oturumu | Normal oyun oynayarak 2 saat konuşun. Bitince **kapatmadan önce** Ayarlar → Gelişmiş → İstatistik bölümünün fotoğrafını çekin. Kopma, cızırtı, robot ses olduysa saatini not edin. | Kopma yok; sayaçlarda kaçan süre / kesinti az ya da sıfır |
| 7 | İşlemci ve bellek | Oturumun başında ve sonunda Görev Yöneticisi'nde (Mac: Etkinlik Monitörü) SefaVoice satırının İşlemci % ve Bellek değerini yazın. | Bellek 2 saatte belirgin büyümez |
| 8 | FPS ve ping | Aynı oyunda, aynı yerde 5'er dakika: (a) SefaVoice kapalı, (b) görüşme açık. Oyunun kendi FPS/ping göstergesinden ortalamayı yazın. İmkân varsa (c) aynı şeyi Discord ile. | (a) ile (b) arasında belirgin fark yok |
| 9 | Ses gecikmesi — tek bilgisayar | Geliştirici paketindeki (`sefavoice-dev-windows-x64`) `call.exe` ile: kulaklığın bir tekini mikrofona dayayın, `call.exe --local --latency --secs 30 --ns light --adapt` çalıştırın, çıktıdaki `summary.latency … p50_ms=` değerini yazın. `matched=0` ise `--threshold 0.03` ekleyin. | Sayı o bilgisayarın ses kartı dahil hat gecikmesidir; **ağ dahil değildir** (üstüne ping ÷ 2 eklenir) |
| 10 | Ses gecikmesi — gerçek görüşme (kaba) | Biri kalemle masaya vurur; diğeri kulaklıkta duyduğu anda o da vurur; ilk kişi telefonla ikisini kaydeder ve aradaki süreye bakar. 5 tekrar. | Kaba bir üst sınırdır (karşı tarafın tepki süresi dahil) |
| 11 | Kulaklık çıkarma/takma | Görüşme sırasında kulaklığı çıkarıp 10 sn sonra takın (USB ve varsa Bluetooth). | Ses birkaç saniyede geri gelir; uygulama kapanmaz. (Mac'te varsayılan cihaz değişimini izlemediği biliniyor) |
| 12 | Uyku sonrası | Görüşme yokken bilgisayarı 5 dk uyutup uyandırın, sonra arayın. Bir de görüşme sırasında uyutun. | Uyandıktan sonra arama yapılabilir; görüşme koptuysa uygulama bunu söyler |
| 13 | İnternet kesintisi | Görüşmede modemi/Wi-Fi'ı 20 sn kapatıp açın. | "Yeniden bağlanıyor" yazar, 60 sn içinde ses geri gelir ya da yeni kod ister |
| 14 | Telefon interneti | Bir taraf telefonun internet paylaşımına bağlanıp eşleşmeyi ve aramayı dener. Mümkünse o sırada telefonda başka yükleme yapın. | Bağlanırsa: gecikme ve oyun pingi artıyor mu not edin (dar bağlantı bulgusu T009-D3). Bağlanmazsa: hangi adımda kaldığını yazın — bu da geçerli bir sonuçtur |
| 15 | IPv6 var mı | İki taraf da tarayıcıdan bir "IPv6 test" sayfası açar (ör. test-ipv6.com) ve yalnız **"IPv6 var / yok"** sonucunu yazar. | İkinizde de varsa: ikiniz de Ayarlar → Bağlantı'dan "IPv6 ile de bağlanmayı dene"yi açıp uygulamayı yeniden başlatın, "Dış adresimi otomatik bul" kapalıyken yeni kodla bağlanmayı deneyin; ertesi gün tek tuşla aramayı deneyin (T024-GC) |

**Sonuç tablosu (kullanıcı doldurur):**

| No | Tarih | Sonuç (Oldu / Olmadı / Kısmen) | Sayı ya da gözlem | Not |
|---|---|---|---|---|
| 1 İlk eşleşme | | | süre: … dk | |
| 2 Mikrofon gizliliği | | | | |
| 3 Tek tuşla arama | | | … / 6 başarılı | |
| 4 Hazır bekle | | | | |
| 5 Gürültü: Ham / Hafif / Güçlü | | | puanlar: … / … / … | |
| 6 İki saatlik oturum | | | kopma sayısı: … | |
| 7 İşlemci % / Bellek | | | baş: … / son: … | |
| 8 FPS / ping | | | kapalı: … · açık: … · Discord: … | |
| 9 Gecikme (tek PC) | | | p50: … ms | |
| 10 Gecikme (görüşme, kaba) | | | … ms | |
| 11 Kulaklık çıkar-tak | | | geri gelme: … sn | |
| 12 Uyku | | | | |
| 13 İnternet kesintisi | | | geri gelme: … sn | |
| 14 Telefon interneti | | | | |
| 15 IPv6 | | | ben: … · arkadaşım: … | |
