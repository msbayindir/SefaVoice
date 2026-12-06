# T010 — NAT geçişi, iki yönlü davet ve yeniden bağlanma

**Durum:** PLANNED

## Amaç
Port yönlendirme yapılamayan ağlarda doğrudan bağlantı şansını artırmak (eşzamanlı arama ile hole punching), isteğe bağlı STUN ve onaylı UPnP eklemek, yol kaybında yeniden bağlanmayı tamamlamak.

## Kapsam dışı
Relay/TURN uygulaması (yalnızca tasarım belgesi). iroh fallback'inin uygulanması (S1 başarısızlık sırası gerektirmedikçe). Çift CGNAT'ı "çözmek".

## Önkoşullar
T007 kabul edilmiş. S1 sonucu (soket paylaşımı yöntemi). İki evin ağ türü bilgisi.

## Bağımlı görevler
T007. T012 bunu bekler. T008, T009, T011 ile paralel.

## Yetkili dosyalar/modüller
`crates/sv-net/**` (T004 kapalı; bu görev tek yazar), `crates/sv-engine/src/session.rs` (T006 kapalı; tek yazar), `docs/` için relay tasarım metni (raporla teslim).

## İlgili ADR
[002](../adr/ADR-002-baglanti-ve-davet.md), [001](../adr/ADR-001-transport.md), [008](../adr/ADR-008-guvenlik-ve-kimlik.md); [SECURITY §6](../SECURITY.md)

## Beklenen davranış ve arayüz sözleşmesi
- **Aday toplama:** yerel arayüz adresleri (IPv4/IPv6; overlay arayüzleri dahil), kullanıcının elle girdiği kamu adresi/port, isteğe bağlı STUN yanıtı. Davete yalnızca gerekli adaylar girer.
- **İki yönlü davet:** katılımcı yanıt kodu üretir (sürüm, oturum kimliği, katılımcı anahtarı, adaylar, HMAC); host yapıştırır. Bundan sonra iki rolde TLS sabitleme.
- **Eşzamanlı arama:** iki taraf karşı tarafın tüm adaylarını arar; QUIC Initial paketleri delme probudur; ~15 s pencere. **Çapraz bağlantı:** küçük açık anahtarın başlattığı kalır. Davet ilk Auth'ta katılımcı anahtarına bağlanır; aynı anahtardan ikinci Auth kabul; ses tekilleştirmeden sonra başlar.
- Davet beklerken host'un NAT eşlemesini canlı tutma (aynı soketten periyodik gönderim).
- **STUN (varsayılan kapalı):** kullanıcı sunucu adresini kendisi girer; açarken "bu sunucu kamu IP'nizi görür" uyarısı.
- **UPnP (varsayılan kapalı):** her kullanımda onay diyaloğu; tek UDP portu; sınırlı kira; çıkışta ve hata yolunda silinir.
- **Yeniden bağlanma:** bağlıyken aday güncellemeleri karşıya gönderilir; yol ölünce iki taraf son bilinen adayları eşzamanlı arar (0.5 s → 8 s geri çekilme, toplam 60 s); `rebind` yerel adres değişiminde; süre dolunca `YeniDavetGerekli`.
- `EngineEvent` (ağ değişti, uykudan dönüldü) işleyicisinin tamamı.
- Bağlantı modu raporu (LAN / doğrudan IPv4 / IPv6 / delinmiş / overlay) UI için gerçek veriden.
- **Relay tasarım notu:** küçük VPS/ev sunucusunda çalışacak relay'in (TURN veya iroh-relay) nasıl ekleneceği; uygulanmaz.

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
