# ADR-002 Bağlantı senaryoları, davet, hole punching, yeniden bağlanma

- **Durum:** Kabul edildi (plan aşaması). Uygulamayla **doğrulanmadı**; aşağıdaki doğrulama adımları sonucu değiştirebilir.
- **Tarih:** 2026-12-06
- **Karar veren:** Fable (baş mimar); bağımsız denetim kaydı: [../REVIEW.md](../REVIEW.md)
- **İlgili görevler:** T000, T004, T007, T010

## Bağlam
Ürün gereksinimleri ve araştırma kanıtı: [../PLAN.md](../PLAN.md) §0 ve [../RESEARCH.md](../RESEARCH.md).

## Karar, gerekçe, alternatifler ve fallback
| Senaryo | Üçüncü taraf olmadan | Aşama |
|---|---|---|
| Aynı LAN | mDNS + manuel IP | MVP — **durum 2026-12-21: mDNS uygulanmadı** (yalnız etiket türetimi var); aynı ağda bağlantı kodlardaki ev içi adreslerle kurulur |
| Genel IPv4 + manuel port yönlendirme | Evet | MVP |
| İki tarafta global IPv6 | Evet; güvenlik duvarı kuralı gerekebilir | T024 ile uygulandı (isteğe bağlı, varsayılan kapalı; gerçek ağda ÇALIŞTIRILMADI) |
| Cone NAT ↔ cone NAT | İki yönlü kopyala-yapıştır davet+yanıt; kamu adresi için **isteğe bağlı, varsayılan kapalı** STUN | T010 |
| UPnP/NAT-PMP | Yalnızca her seferinde açık onayla; tek UDP portu, sınırlı kira, çıkışta silinir | T010 — **durum 2026-12-21: uygulanmadı**; kullanıcı kararıyla ("modeme dokunmayalım") ertelendi |
| Tek taraf simetrik NAT/CGNAT | Bazen | T010 |
| **Çift CGNAT** | **Garanti edilemez.** Çıkış: IPv6; kullanıcının kurduğu Tailscale/ZeroTier (uygulama LAN arayüzü gibi görür); kendi VPS/ev sunucusunda relay (yalnızca belgelenir) | Belge |

- **Davet içeriği:** sürüm, 16 B oturum kimliği, host Ed25519 açık anahtarı, yalnızca gerekli adres adayları, son kullanma (**varsayılan 5 dk, en çok 15 dk; ilk kullanımda biter**), 16 B tek kullanımlık sır, sağlama. base32/base64url, ~200–360 karakter. Bekleyen davetler **yalnızca bellekte** (uygulama yeniden başlarsa geçersiz); host iptal edebilir. Kısa oda kodu kullanılamaz (adres/anahtar taşımaz, buluşma sunucusu ister).
- **Pano:** davet kopyalanırken pano geçmişi ve bulut eşitlemesinden hariç tutma biçimleri ayarlanır; kullanıcıya davetin IP adresi içerdiği söylenir. (Panoyu sonradan silme önerisi reddedildi — §12.)
- **Roller ve çapraz bağlantı (tasarım; S1 ile doğrulanır):**
  - **Her uç nokta tek UDP soketinde hem sunucu hem istemci yapılandırmasına sahiptir.**
  - **Tek yönlü davet** (host erişilebilir, katılımcının adayları bilinmiyor): yalnızca katılımcı arar.
  - **İki yönlü davet ve eşleşmiş yeniden bağlantı** (iki tarafın adayları da biliniyor): **iki taraf da karşı tarafın tüm adaylarını eşzamanlı arar.** Giden QUIC Initial paketleri aynı zamanda delme probudur — birincil tasarım budur, ayrı ham prob gerekmez. Arayan taraf, TLS'te karşı tarafın anahtarını bekler (davet/yanıt kodundan ya da sabitlenmiş kayıttan bilinir).
  - **Çapraz bağlantı kuralı (her akışta geçerli):** iki bağlantı da kurulursa **açık anahtarı sözlük sırasında küçük olan tarafın başlattığı** tutulur; diğeri belirli bir hata koduyla kapatılır. Auth'u hangi bağlantı kalırsa kalsın davet rolündeki katılımcı gönderir.
  - **Yanıt kodu içeriği (iki yönlü akış):** sürüm, oturum kimliği, katılımcı açık anahtarı, katılımcı adres adayları ve bunların tümü üzerinde `HMAC(davet_sırrı, …)`. Host yanıtı yapıştırınca **iki taraf da karşı anahtarı bilir**; bu akışta hem istemci hem sunucu rolündeki doğrulayıcılar beklenen anahtarı TLS düzeyinde sabitler. "Bilinmeyen anahtar kabulü" yalnızca **tek yönlü davette host'un sunucu tarafı doğrulayıcısında** vardır.
  - **S1 geçme ölçütü:** LAN'da 100/100 eşzamanlı aramada tam olarak bir bağlantı kalır ve Auth tam bir kez başarılı olur; iki ayrı NAT arasında 15 s içinde ≥9/10 bağlantı. NAT ölçütü yalnızca test çifti §7.2 kontrolüyle **CGNAT/simetrik olmadığı doğrulanmış** iki NAT ise geçerlidir; değilse sonuç "sonuçsuz" sayılır (başarısızlık değil) ve uygun bir çift bulunana kadar yalnızca LAN ölçütü bağlayıcıdır. **Başarısızlık sırası:** (1) `AsyncUdpSocket` sarmalayıcısıyla ham prob; (2) NAT geçişi için iroh fallback'i; (3) hole punching kapsamdan çıkar — yalnızca doğrudan erişilebilir host + overlay desteklenir ve bu kullanıcıya bildirilir. **`Transport` trait'i S1'den sonra dondurulur.**
- **Yeniden bağlanma:** RFC 9000'de yalnızca istemci adres değiştirebilir; bu yüzden göçe güvenilmez. (1) Bağlıyken iki taraf güncel adres adaylarını kontrol stream'inde birbirine yollar; (2) yol ölünce **iki taraf da** karşı tarafın son bilinen tüm adaylarını eşzamanlı arar (yukarıdaki çapraz bağlantı kuralı; 0.5 s → 8 s üstel geri çekilme; **toplam pencere 60 s**); böylece tek tarafın adresi değişse bile değişmeyen tarafa ulaşılır; (3) iki adres de değiştiyse sinyalleşme kanalı kalmaz → 60 s sonunda UI'da birinci sınıf **"Yeni davet gerekli"** durumu ve yönlendirmeli akış.
- **Dinleme penceresi:** uç nokta yalnızca oda açıkken, görüşme sırasında veya yeniden bağlanma penceresinde dinler; kalıcı dinleyici yok.
- **mDNS gizliliği:** yalnızca etkin davetle hosting yapılırken yayın; örnek adı = `HMAC(davet_sırrı, "mdns")` kısaltması (yalnızca davet sahibi tanır); makine/kullanıcı adı ve anahtar yok. Katılımcı yalnızca bağlanırken sorgular.
- Uygulama firewall/UPnP/modem ayarını izinsiz asla değiştirmez.

## Doğrulama
T000/S1: eşzamanlı arama, çapraz bağlantı tekilleştirme, Auth tam bir kez (geçme ölçütü metinde). T010: NAT matrisi kaydı, tek taraf adres değişiminde 60 s içinde yeniden bağlanma. T007: ağ türü kontrolü.

## Değişiklik kaydı
- 2026-12-06: İlk sürüm (plan revizyon 4).
- 2026-12-07: T000 S1 sonucu işlendi (aşağıdaki ek).

## Ek A — T000 S1 sonucu (2026-12-07)
Kanıt: `spikes/s1-quinn-dial/RESULT.md` (dal `t000/net`), CI koşuları 47704716362 ve 47706169358; bağımsız inceleme: KRİTİK/YÜKSEK yok.

- **Loopback ölçütü GEÇTİ:** eşzamanlı (0 ms) ve kaydırmalı (0–30 ms) setlerde 100/100 + 100/100, iki koşuda: iki tarafta tam bir canlı bağlantı, iki taraf aynı bağlantıda (exporter eşitliği), yaşayan bacağı küçük anahtar başlatmış, davet tam bir kez bağlanmış. **Gerçek LAN'da ve iki-NAT'ta ÇALIŞTIRILAMADI** (tek PC; PC-A'da SAC). `Transport` trait'i T001'de dondurulur ama LAN ölçütü T006'da iki PC'de yeniden koşulur; NAT ölçütü T010'da.
- **N7 davranışı doğrulandı (loopback):** ilk Auth daveti katılımcı anahtarına bağlar; aynı anahtardan ikinci Auth kabul; başka anahtar ret; başka bağlantıda tekrar oynatma ret (kanal bağlama); 5 hatalı MAC daveti yakar.
- **Kural genişletmesi (inceleme bulgusu O1 — spike'ta sınanmadı):** mevcut kural yalnızca "her yönde tek bacak" durumunda deterministik. Ürün kuralı:
  1. Tutulacak bağlantı = küçük anahtarlı tarafın başlattıkları arasından, **TLS exporter'dan türetilen bağlantı kimliği** (`exporter("EXPORTER-SefaVoice-leg-v1")`) sözlük sırasında en küçük olan. İki taraf aynı değeri hesaplar; "ilk görülen" gibi yerel sıraya dayanılmaz.
  2. Hiçbir taraf bir bacağı tek taraflı zaman aşımıyla "yedek" ilan edip diğerini kapatmaz. Küçük anahtarlı taraf seçtiği bacakta kontrol akışından `KeepLeg` bildirir; diğer taraf yalnızca bu bildirimi aldığı bacağı tutar, kalanları kapatır. Bildirim penceresi dolarsa (ör. 3 s) tüm bacaklar kapatılır ve arama yeniden başlar (bağlantısız kalma yerine yeniden deneme).
  3. Aynı yönde yeniden arama, önceki deneme sonuçlanmadan yeni bacak açmaz (deneme başına tek bekleyen bacak/aday).
  Bayt düzeyi tarif T004 görev dosyasına; kayıp/gecikme enjekte eden tekilleştirme testi T004 (loopback + bozma katmanı) ve T010 (çoklu aday) için zorunlu. `KeepLeg` mesaj tipi T001'de `sv-core` kontrol mesajlarına eklenir.

## Ek B — T004 sonucu: davet kipinde bacak seçimi (2026-12-07)
Kanıt: `crates/sv-net/src/punch.rs` (`select_leg_invite`), test `invite_two_legs_same_joiner_dedup_under_impairment` (5 tohum, %3 kayıp, 10±10 ms gecikme; loopback), CI 47738840948; bağımsız inceleme 2 tur.

- **Ek A kural 1'e ekleme:** davet kipinde aday küme "küçük anahtarlı tarafın başlattıkları" değil, **tüm bacaklardır**; tutulacak bacak = `leg_id` (exporter `EXPORTER-SefaVoice-leg-v1`) en küçük olan. Gerekçe: tek yönlü davette bütün bacakları katılımcı başlatır; host'un anahtarı küçükse Ek A filtresi boş küme verir. Kural başlatandan bağımsız olduğundan iki yönlü davetle (T010) de uyumludur. Sabitlenmiş (eşleşmiş) kipte Ek A kural 1 aynen geçerlidir.
- Kural 2 değişmedi: bağlayıcı karar küçük anahtarlı tarafın `KeepLeg` bildirimidir; kümeler kayıp yüzünden farklı görülse de diğer taraf yalnız bildirilen bacağı tutar.
- Ek A'daki "5 hatalı MAC daveti yakar" davranışı **kaldırıldı** ([SECURITY §4](../SECURITY.md)).
- Açık kalan (T010): `KeepLeg` penceresi, yeniden arama kuralı (kural 3), çoklu aday; gerçek LAN (T006) ve iki-NAT (T010).

## Ek B — T010 sonuçları, çift CGNAT yolu ve relay tasarım notu (2026-12-12)

**Uygulama notu (Ek A'dan sapma):** davet kipinde karar veren (küçük anahtarlı) taraf, "en küçük `leg_id`" yerine ilk hazır bacağı seçer; bağlayıcı olan `KeepLeg` bildirimidir, iki uç aynı bacakta yakınsar (testli). Katılımcı, davet süresi boyunca (5 dk) en çok 8 s geri çekilmeyle yeniden arar.

**Delik açmanın sınırı (yalnız süreç içi benzetim; gerçek ağda DOĞRULANMADI):** koni ↔ koni ve tam koni ↔ simetrik NAT'ta bağlantı kurulur; port-kısıtlı ↔ simetrik ve simetrik ↔ simetrik NAT'ta **kurulmaz**. Operatör CGNAT'ı ve mobil ağlar çoğunlukla simetrik davranır.

**Çift CGNAT / simetrik NAT'ta kullanıcıya önerilen yol (sırayla):**
1. Taraflardan birinin IPv6'sı ya da kamu IPv4'ü varsa o taraf oda sahibi olur (kamu IPv4'te delik açma çoğunlukla yeter).
2. Operatörden CGNAT dışına alınmayı istemek (Türkiye'de çoğu operatörde ücretsiz/ucuz talep; DOĞRULANMADI, operatöre göre değişir).
3. Overlay ağ (ör. Tailscale/ZeroTier): üçüncü taraf servis; yalnız kullanıcının kendi kararıyla. Uygulama overlay arayüz adresini aday olarak zaten kabul eder.
4. Relay (aşağıda) — maliyet ve yeni dış servis demektir; **kullanıcı kararı olmadan yapılmaz**.

**Relay tasarım notu (uygulanmadı):** küçük bir VPS ya da ev sunucusunda çalışan UDP aktarıcı (TURN ya da iroh-relay benzeri). Varsayılan kapalı; yalnız açık kullanıcı onayıyla ve yalnız doğrudan bağlantı/delik açma başarısız olduğunda kullanılır. Relay yalnız şifreli QUIC paketlerini görür; uçtan uca TLS 1.3 ve anahtar sabitleme değişmez (relay sesi çözemez, ama iki ucun IP adresini ve trafik zamanlamasını/hacmini görür). Erişim, davet sırrından türetilen kısa ömürlü HMAC belirteciyle; bağlantı ve bant genişliği hız sınırlı; IP adresi loglanmaz. Ek gecikme = iki ucun relay'e uzaklığı. Açık sorular: barındırma maliyeti ve kimin işleteceği (kullanıcı kararı), belirteç yenileme, kötüye kullanım sınırı.
