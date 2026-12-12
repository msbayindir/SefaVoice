# T010 — NAT geçişi, iki yönlü davet ve yeniden bağlanma

**Durum:** ACCEPTED (kısmi) — 2026-12-12, `main-rqaht3` `cc4d58d`, CI 48978031139. Gerçek ağ kriterleri ÇALIŞTIRILMADI ([REVIEW](../REVIEW.md) T010-GC; adımlar aşağıda "Elle test"). UPnP ve çift yığın soket ertelendi.

## Amaç
Port yönlendirme yapılamayan ağlarda doğrudan bağlantı şansını artırmak (eşzamanlı arama ile hole punching), isteğe bağlı STUN ve onaylı UPnP eklemek, yol kaybında yeniden bağlanmayı tamamlamak.

## Kapsam dışı
Relay/TURN uygulaması (yalnızca tasarım belgesi). iroh fallback'inin uygulanması (S1 başarısızlık sırası gerektirmedikçe). Çift CGNAT'ı "çözmek".

## Önkoşullar
**Sıra değişikliği (kullanıcı kararı 2026-12-12):** bu görev T007'den (M1) **önce** yapılır; aşağıdaki "T007 kabul edilmiş" önkoşulu kaldırıldı. Bilinen ağ: PC-A evi kamu IPv4 (CGNAT değil); kardeşin evi bilinmiyor.

T007 kabul edilmiş. S1 sonucu (soket paylaşımı yöntemi). İki evin ağ türü bilgisi.

## Bağımlı görevler
T007. T012 bunu bekler. T008, T009, T011 ile paralel.

## Yetkili dosyalar/modüller
`crates/sv-net/**` (T004 kapalı; bu görev tek yazar), `crates/sv-engine/src/session.rs` (T006 kapalı; tek yazar), `docs/` için relay tasarım metni (raporla teslim).

### Kapsam ve yetki kararı (entegratör, 2026-12-12 — bağlayıcı, yukarıdaki satırı genişletir)
- **UPnP bu turda YAPILMAZ** (T010-U olarak ertelendi): kullanıcı kararı "modeme dokunmayalım"; UPnP modem ayarı değiştirir. Kabul kriterlerindeki UPnP maddeleri bu tur için geçerli değil.
- **Ek yetkili dosyalar (tek yazar, bu görevin geliştiricisi; entegratör sırası bu görevle serileştirildi):** `crates/sv-core/src/net/**` ve `crates/sv-core/src/engine.rs` (yanıt kodu biçimi, aday güncelleme/`KeepLeg` kontrol iletileri, bağlantı modu — yalnız ekleme; mevcut tel biçimleri bozulmaz, sürüm notu yazılır), `crates/sv-engine/src/controller.rs` (yalnız oturum bağlama için gerekiyorsa), `crates/sv-engine/tests/**`, `crates/sv-net/tests/**`, `crates/sv-app/src/**` (yanıt kodu yapıştırma/kopyalama, "dış adresimi otomatik bul" anahtarı, bağlantı modu satırı — asgari), `crates/sv-secrets/**` (yalnız aday saklama politikası gerekiyorsa), `fuzz/**` (yeni ayrıştırıcılar için hedef + tohum), `.github/workflows/ci.yml` (yalnız yeni test adımı; `probe-stun.yml` silinir). `sv-engine/pipeline*` ve ses yolu **yasak**.
- **Yeni bağımlılık yok.** STUN istemcisi (RFC 5389 Binding isteği/yanıtı, yalnız XOR-MAPPED-ADDRESS) elle, sınır denetimli ve fuzz hedefli yazılır; DNS çözümlemesi `std` ile, ses dışı thread'de, yalnız anahtar açıkken. STUN sorgusu QUIC ile **aynı UDP soketinden** çıkmalıdır (eşleme aynı olsun; S1 sonucu). Mümkün değilse dur ve bildir.
- **STUN onayı kalıcı saklanmaz** (her açılışta kapalı başlar); kalıcı ayar T012'de kullanıcıya sorulur.
- Kırpma sırası (süre/karmaşıklık taşarsa bildirerek): 1) iki yönlü davet + eşzamanlı arama + tam çapraz bacak, 2) STUN, 3) yeniden bağlanma + aday güncelleme, 4) bağlantı modu raporu, 5) IPv6/çift yığın, 6) relay tasarım notu.

## İlgili ADR
[002](../adr/ADR-002-baglanti-ve-davet.md), [001](../adr/ADR-001-transport.md), [008](../adr/ADR-008-guvenlik-ve-kimlik.md); [SECURITY §6](../SECURITY.md)

## Beklenen davranış ve arayüz sözleşmesi
- **Aday toplama:** yerel arayüz adresleri (IPv4/IPv6; overlay arayüzleri dahil), kullanıcının elle girdiği kamu adresi/port, isteğe bağlı STUN yanıtı. Davete yalnızca gerekli adaylar girer.
- **İki yönlü davet:** katılımcı yanıt kodu üretir (sürüm, oturum kimliği, katılımcı anahtarı, adaylar, HMAC); host yapıştırır. Bundan sonra iki rolde TLS sabitleme.
- **Eşzamanlı arama:** iki taraf karşı tarafın tüm adaylarını arar; QUIC Initial paketleri delme probudur; ~15 s pencere. **Çapraz bağlantı:** küçük açık anahtarın başlattığı kalır. Davet ilk Auth'ta katılımcı anahtarına bağlanır; aynı anahtardan ikinci Auth kabul; ses tekilleştirmeden sonra başlar.
- Davet beklerken host'un NAT eşlemesini canlı tutma (aynı soketten periyodik gönderim).
- **STUN (varsayılan kapalı):** "Devir ekleri"ndeki STUN kararı geçerlidir (tek açık kullanıcı eylemi; önerilen varsayılan `stun.cloudflare.com:3478`, değiştirilebilir; uyarı metni).
- **UPnP (varsayılan kapalı):** her kullanımda onay diyaloğu; tek UDP portu; sınırlı kira; çıkışta ve hata yolunda silinir.
- **Yeniden bağlanma:** bağlıyken aday güncellemeleri karşıya gönderilir; yol ölünce iki taraf son bilinen adayları eşzamanlı arar (0.5 s → 8 s geri çekilme, toplam 60 s); `rebind` yerel adres değişiminde; süre dolunca `YeniDavetGerekli`.
- `EngineEvent` (ağ değişti, uykudan dönüldü) işleyicisinin tamamı.
- Bağlantı modu raporu (LAN / doğrudan IPv4 / IPv6 / delinmiş / overlay) UI için gerçek veriden.
- **Relay tasarım notu:** küçük VPS/ev sunucusunda çalışacak relay'in (TURN veya iroh-relay) nasıl ekleneceği; uygulanmaz.

## Devir ekleri (2026-12-07, bağlayıcı — T004/T006 incelemelerinden)
- **Çapraz bacak (T006-D1):** ADR-002 Ek A kural 1/2 tam uygulanır (`leg_id` exporter'dan, küçük anahtarlı tarafın `KeepLeg` bildirimi; tek taraflı `DuplicateLeg` kapatması kalkar). Asılı aramanın yeni aramayı bekletmesi, kapatma sırasında iptal edilen aramanın eşte "kapattı" görünmesi ve bayat bacağın `Listening`'de kabulü kapatılır. **Gecikme/kayıp/kara delik vekilli gerçek QUIC yakınsama testi CI'a girer** (benzetim tek başına yetmez; 2. incelemecinin deneyi örnek).
- **Adaylar (T006-D6):** davet/aday listesi çok kartlı ve VPN'li makinede doğru adresi, varsa IPv6'yı içerir.
- **T006-O3:** kullanıcı onaylarsa son eş adresi `sv-secrets` kayıt v2'ye (DPAPI) eklenir — sözleşme değişikliği isteği, görev başında entegratör sırasıyla; "eşi unut" adresi de siler; adres loglanmaz.
- **T004'ten:** T001-O1 (yanıt kodu biçimi), T004-D1 (`MAX_AWAITING_AUTH`), D2, D4, D9, D10; T004-O7 (mDNS) ayrı karar.
- **STUN kararı (2026-12-07; kullanıcı kararı mimara bıraktı — "sen kendin bak"):** STUN **varsayılan kapalı kalır**; açmak tek, açık bir kullanıcı eylemidir (ilk kullanımda sorulan "dış adresimi otomatik bul" anahtarı; metin: "bu sunucu yalnız dış IP adresinizi ve zamanı görür, ses oradan geçmez"). Açılınca önerilen varsayılan sunucu `stun.cloudflare.com:3478` (belgeli, ücretsiz; [RESEARCH](../RESEARCH.md)); kullanıcı değiştirebilir (önceki "kullanıcı adresi kendisi girer" şartı buna gevşetildi). Yalnız oda açarken/ararken tek sorgu; sürekli yoklama yok; DNS çözümlemesi de yalnız bu anahtar açıkken. Yanıt güvenilmeyen girdidir. Sunucu yanıt vermezse elle adres alanına düşülür. Relay yok.
- **Öncelik:** kullanıcı "başkaları da kullanabilmeli, tak çalıştır" hedefini koydu (2026-12-07) → T007'den sonra paralel görevler içinde T010 ilk başlatılır.
- **T007 hazırlık incelemesinden (2026-12-12; [REVIEW](../REVIEW.md) T007H-…):** (O3) saklanan/aday listesinde kararlı adres (kullanıcının verdiği, davetten gelen) önce gelir; gelen bağlantıda görülen NAT kaynak adresi başa yazılmaz. (D1) saklı adreste anahtar uyuşmazlığı o adresi eler, diğer adresler denenir; hepsi tükenince kullanıcıya bildirilir. (D4) adaylar paralel/kademeli denenir (ölü aday başına 5 s beklenmez). (D3) IPv6: uç nokta çift yığın ya da adres ailesi başına soket; adresler saklanmadan önce kanonikleştirilir (IPv4-eşlemeli → IPv4); kapsam kimliği gereken adres reddedilir. (D7) `probe-stun.yml` kaldırılır.
## Güvenlik / gerçek zamanlı sınırlar
Varsayılanda sıfır dış istek korunur; STUN/UPnP yalnızca açık kullanıcı eylemiyle. STUN yanıtı güvenilmeyen girdidir (yalnızca aday üretir). Aday listesi boyut sınırlı; karşıdan gelen aday güncellemeleri hız sınırlı ve özel/geçersiz adres sınıflarına karşı süzülür. Sabitlenmiş kipte yabancı anahtar iki rolde TLS düzeyinde reddedilir; etkin eş yerinden edilemez.

## Testler ve ölçüm yöntemi
- CI: süreç içi NAT benzetimi (cone/simetrik) ile eşzamanlı arama; çapraz bağlantı 100/100; tek tarafın adresi değişince 60 s içinde yeniden bağlanma; iki adres de değişince `YeniDavetGerekli`; aday süzme ve hız sınırı.
- Elle: gerçek ağ matrisi — ev NAT ↔ ev NAT, ev NAT ↔ telefon hotspot'u (CGNAT), IPv6, overlay; her biri için başarı ve bağlanma süresi. Paket yakalamayla varsayılanda sıfır dış istek ve STUN açıkken yalnızca yapılandırılan sunucu.
- UPnP: eşleme oluşturma/silme (destekleyen modemde, elle).

## Kabul kriterleri
- [ ] Çapraz bağlantı testleri deterministik geçer; Auth tam bir kez etkili (N7).
- [ ] Yeniden bağlanma testleri geçer (tek adres değişimi ≤60 s; çift değişimde doğru durum).
- [ ] Gerçek ağ matrisi tablo halinde raporlandı; başarısız senaryolar **başarısız** olarak yazıldı.
- [ ] STUN ve UPnP varsayılan kapalı; açılmadan hiçbir dış istek yok (paket yakalama).
- [ ] UPnP eşlemesi çıkışta ve çökme sonrası bir sonraki açılışta temizleniyor.
- [ ] Çift CGNAT sonucu ve kullanıcıya önerilen yol (IPv6 / overlay / relay) belgeye girecek biçimde teslim edildi.
- [ ] T004 güvenlik testleri hâlâ geçer.

## Reviewer checklist
- Davet tüketimi ile çapraz bağlantı arasında yarış kaldı mı? (N7, N8)
- Aday güncellemesiyle eşi keyfi adrese paket göndermeye zorlamak (yansıtma) mümkün mü?
- Kullanıcı onayı olmadan UPnP/STUN tetikleyen bir yol var mı?
- Yeniden bağlanma döngüsü pil/ağ israfına dönüşüyor mu (60 s sonrası duruyor mu)?

## Geri alma yöntemi
[README](README.md). Delme ve STUN/UPnP ayarla kapatılıp T007 davranışına dönülebilir. Yanıt kodu biçimi tel protokolüne eklemedir (sürüm notu).

## Rapor formatı
[README](README.md) + ağ matrisi tablosu.

## Elle test (iki Windows PC, ayrı evler; henüz ÇALIŞTIRILMADI)
Paket: yeşil CI koşusunun `sefavoice-windows-x64` çıktısı; **iki tarafta aynı paket**. Modem/firewall ayarı değiştirilmez. Windows güvenlik duvarı ilk açılışta sorarsa "özel ağlar" için izin yeterlidir (kullanıcının kendi kararı).
1. **A (oda sahibi):** "Dış adresimi otomatik bul" kutusunu işaretler (bu, `stun.cloudflare.com`'a tek bir "adresim ne" sorusu gönderir) → oda oluşturur → davet kodunu B'ye (WhatsApp vb.) yollar.
2. **B (katılan):** aynı kutuyu işaretler → davet kodunu yapıştırıp katılır. Doğrudan bağlanırsa 4. adıma geçilir. Bağlanamazsa ekranda **yanıt kodu** çıkar → B bunu A'ya yollar.
3. **A:** yanıt kodunu yapıştırır. İki program birbirini aynı anda arar (≈15 s pencere).
4. İki ekranda **aynı 4 kelime** görünmeli; telefonda/mesajda karşılaştırıp iki taraf da onaylar. Ses başlar.
5. Not edilecekler: bağlandı mı; kaç saniyede; ekrandaki "bağlantı türü" satırı; 15 dk konuşmada kesilme oldu mu; iki programı kapatıp açınca **kodsuz** yeniden bağlandı mı.
6. Bağlanamazsa: ekrandaki ileti, iki evin ağ türü (modem WAN IP'si ↔ "ip adresim" aynı mı), STUN kutusu açık mıydı. Başarısız deneme **başarısız** olarak kaydedilir.
İsteğe bağlı: biri telefon hotspot'una geçip tekrar (CGNAT senaryosu); görüşme sürerken Wi-Fi'yi kapat-aç (≤60 s'de toparlanma); Wireshark ile varsayılanda dış istek olmadığı.
