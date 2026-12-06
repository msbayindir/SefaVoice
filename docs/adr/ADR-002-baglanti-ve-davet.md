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
| Aynı LAN | mDNS + manuel IP | MVP |
| Genel IPv4 + manuel port yönlendirme | Evet | MVP |
| İki tarafta global IPv6 | Evet; güvenlik duvarı kuralı gerekebilir | MVP (aday), punch T010 |
| Cone NAT ↔ cone NAT | İki yönlü kopyala-yapıştır davet+yanıt; kamu adresi için **isteğe bağlı, varsayılan kapalı** STUN | T010 |
| UPnP/NAT-PMP | Yalnızca her seferinde açık onayla; tek UDP portu, sınırlı kira, çıkışta silinir | T010 |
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
