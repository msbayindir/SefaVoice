# T004 — Kimlik, davet ve güvenli transport (LAN)

**Durum:** ACCEPTED (kısmi) — 2026-12-07, `main-rqaht3` `323d998`; fuzz ≥1 saat bağımsız doğrulanmadı, paket yakalama çalıştırılmadı ([REVIEW](../REVIEW.md) "T004")

## Amaç
Kimlik anahtarı ve sır deposu, davet biçimi, TLS doğrulayıcıları, Auth, quinn tabanlı `Transport`, tohumlu bozma katmanı ve sentetik uçtan uca test.

## Kapsam dışı
İki yönlü davet/yanıt akışı ve hole punching (T010), STUN/UPnP (T010), oturum durum makinesi ve SAS arayüzü (T006), mDNS dışındaki keşif.

## Önkoşullar
T001 kabul edilmiş; S1 ve S2 sonuçları (soket paylaşımı, tıkanıklık denetleyicisi kararı, ham açık anahtar).

## Bağımlı görevler
T001. T005 bunu bekler. T002 ve T003 ile paralel.

## Yetkili dosyalar/modüller
`crates/sv-net/**`, `crates/sv-secrets/**`, `fuzz/**`.

## İlgili ADR
[001](../adr/ADR-001-transport.md), [002](../adr/ADR-002-baglanti-ve-davet.md), [008](../adr/ADR-008-guvenlik-ve-kimlik.md), [010](../adr/ADR-010-log-ve-hata.md); [ARCHITECTURE §3–4](../ARCHITECTURE.md); [SECURITY](../SECURITY.md)

## Beklenen davranış ve arayüz sözleşmesi
- **`sv-secrets`:** `SecretStore` trait'i; DPAPI (CurrentUser) uygulaması — kimlik anahtarı + sabitlenmiş eş kaydı tek blob; bellek içi sahte. En çok 1 eş; "eşi unut", "kimliği yenile".
- **Kimlik:** Ed25519; kendinden imzalı sertifika (ya da S2 uygun bulduysa RFC 7250 ham anahtar).
- **TLS yapılandırması:** yalnızca TLS 1.3; ALPN `sefavoice/1`; 0-RTT/early data/bilet kapalı; ring sağlayıcı.
- **Doğrulayıcılar (istemci ve sunucu rolü):** SPKI ayrıştır + sabit-zamanlı karşılaştır; `verify_tls13_signature` sağlayıcıya devredilir; yalnızca `ED25519`; `verify_tls12_signature` hata. Kipler: `Sabitlenmiş(anahtar)`, `Davet` (yalnızca host'un sunucu rolünde bilinmeyen anahtar TLS'i tamamlayabilir).
- **Davet:** kodlama/çözme (sürüm, oturum kimliği, host anahtarı, adaylar, son kullanma, sır, sağlama); bellekte yaşam döngüsü (oluştur, iptal, süre, **ilk başarılı Auth'ta katılımcı anahtarına bağlan**, aynı anahtardan ikinci Auth kabul, 5 hata yakar).
- **Auth:** [ARCHITECTURE §4](../ARCHITECTURE.md)'teki HMAC-SHA256 + exporter yapısı. **Bayt düzeyinde tarif ve test vektörleri bu görevde `docs/SECURITY.md` ekine yazılmak üzere raporda teslim edilir** (belgeyi Fable günceller). SAS türetme işlevi (ayrı exporter etiketi, ≥4 kelime).
- **`Transport` (quinn):** dinle/ara; ses datagramı gönder/al; kontrol stream'i (uzunluk önekli, ≤1 KiB, hız sınırlı); alıcı raporu ve bitrate ipucu tesisatı; `PathStats` dışa aktarımı; gönderim tamponu ~3–5 frame; `send_datagram_wait` kullanılmaz; keep-alive/idle ayarları; S2 kararıysa özel tıkanıklık denetleyicisi.
- **Ön-yetki sınırları:** ≤4 bekleyen el sıkışma, IP başına sınır, token bucket, Retry, `max_concurrent_bidi_streams = 1`, uni = 0, küçük pencereler, 5 s Auth zaman aşımı, Auth öncesi datagram atma.
- **mDNS:** yalnızca etkin davetle hosting sırasında; örnek adı `HMAC(sır, "mdns")` kısaltması.
- **Bozma katmanı:** `Transport` sarmalayıcısı; tohumlu kayıp/burst/gecikme/jitter/yeniden sıralama/çoğaltma/hız sınırı/kopma.

## İnceleme sonrası kararlar (2026-12-07, bağlayıcı)
- "5 hata daveti yakar" kuralı kaldırıldı ([SECURITY §4](../SECURITY.md)).
- TX uyandırma çağrısı (frame başına bir `unpark`): kural istisnası **kullanıcı tarafından onaylandı (2026-12-07)** — [ARCHITECTURE §2](../ARCHITECTURE.md); ölçüm testi bu görevde eklenir.
- mDNS soketi T006'ya taşındı; bu görev yalnız örnek adı türetir.
- Ayrıntı ve ertelenenler: [REVIEW](../REVIEW.md) "T004".

## Güvenlik / gerçek zamanlı sınırlar
Özel kripto yok. Sır/anahtar/davet/IP hiçbir düzeyde loglanmaz. Tüm ağ girdisi boyut ve aralık denetimli; ayrıştırıcılar panik üretmez. Varsayılanda eş dışında hiçbir hedefe paket gönderilmez. Firewall/UPnP'ye dokunulmaz. Ses datagramı gönderim/alım yolunda allocation'dan kaçınılır (ölçülür, raporlanır).

## Testler ve ölçüm yöntemi
[TEST_PLAN §7](../TEST_PLAN.md)'deki bu göreve düşen testlerin tümü: doğrulayıcı negatifleri, 0-RTT/bilet, Auth tekrarı, iki eşzamanlı katılımcı, davet yaşam döngüsü, Auth öncesi datagram, sınırlar, el sıkışma seli (bellek/CPU sınırı **bu görevde sayıyla sabitlenir**), bekleyen yuva işgali, sabitlenmiş kipte yabancı anahtar, eşi unut/kimlik yenile, mDNS içeriği, log kanarya taraması. `cargo-fuzz`: datagram başlığı, kontrol çerçevesi, davet çözücü (≥1 saat/hedef). Sentetik uçtan uca: iki uç nokta süreç içinde, bozma altında sayaç iddiaları. Paket yakalamayla sıfır dış istek (elle).

## Kabul kriterleri
- [ ] Yukarıdaki güvenlik testlerinin tümü CI'da geçer (liste raporda tek tek).
- [ ] Fuzz: hedef başına ≥1 saat, 0 çökme; derlem depoda.
- [ ] Tampon dolunca en eski ses datagramının atıldığı test edilmiş; gönderim kuyruğu sınırını aşmıyor.
- [ ] El sıkışma seli altında bellek/CPU sınırı sayıyla tanımlı ve test geçiyor.
- [ ] Auth bayt tarifi + ≥3 test vektörü teslim edildi.
- [ ] DPAPI deposu gerçek Windows'ta gidiş-dönüş yapıyor; kurcalanmış blob reddediliyor (elle ya da CI).
- [ ] Varsayılanda sıfır dış istek paket yakalamayla gösterildi.

## Reviewer checklist
- Doğrulayıcı imzayı gerçekten doğruluyor mu (`assertion()` kısayolu yok)? Eşin anahtarı TLS oturumundan mı alınıyor?
- HMAC karşılaştırması sabit-zamanlı mı? Exporter etiketi/bağlamı tarifle aynı mı?
- Davet durum geçişlerinde yarış var mı (iki eşzamanlı Auth)?
- Uzunluk önekleri bellek ayırmadan önce mi denetleniyor?
- Loglarda ya da hata mesajlarında sır/IP var mı?
- N7–N8 ([REVIEW](../REVIEW.md)) bu uygulamada kapanıyor mu?

## Geri alma yöntemi
[README](README.md). Bu görev tel protokolü v1'i ve DPAPI blob biçimini sabitler; sonraki değişiklik sürüm artırımı gerektirir.

## Rapor formatı
[README](README.md) + güvenlik testi sonuç tablosu.
