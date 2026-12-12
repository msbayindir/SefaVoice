# ADR-001 Transport: QUIC Datagram (quinn 0.11) + rustls + `ring`

- **Durum:** Kabul edildi (plan aşaması). Uygulamayla **doğrulanmadı**; aşağıdaki doğrulama adımları sonucu değiştirebilir.
- **Tarih:** 2026-12-06
- **Karar veren:** Fable (baş mimar); bağımsız denetim kaydı: [../REVIEW.md](../REVIEW.md)
- **İlgili görevler:** T000, T004, T009

## Bağlam
Ürün gereksinimleri ve araştırma kanıtı: [../PLAN.md](../PLAN.md) §0 ve [../RESEARCH.md](../RESEARCH.md).

## Karar, gerekçe, alternatifler ve fallback
- Ses RFC 9221 datagramlarıyla, kontrol tek güvenilir çift yönlü stream'le. Kendi kriptomuz yok.
- **Doğrulandı:** `send_datagram` tampon dolunca en eski datagramı atar; `PathStats` (rtt, cwnd, kayıp); `export_keying_material`; `congestion_controller_factory`; `Endpoint::rebind`; varsayılan dış istek yok.
- **Zorunlu ayarlar:** `datagram_send_buffer_size` 1 MiB → ~3–5 frame; `send_datagram_wait` yasak; keep-alive ~5 s, idle ~15 s; **yalnızca TLS 1.3; ALPN `sefavoice/1`; 0-RTT, early data ve oturum biletleri kapalı** (her bağlantı tam el sıkışma).
- **Açık teknik risk (Faz 0 spike S2):** datagramlar tıkanıklık penceresine ve pacer'a tabidir. Kayıp/Wi-Fi takılması sonrası Cubic asgari pencereye inerse yüksek RTT'de 20 ms'lik frame'ler tutulabilir ve tampon "en eskiyi at" ile **ek kayıp** üretir. Plan: bozma katmanı altında ölçüm. **Karar kuralı:** RTT 200 ms + %5 kayıp koşulunda, ağ kaybının ötesinde gönderim tamponunda (pencere/pacer yüzünden) atılan frame oranı **> %1** ise `congestion_controller_factory` ile ses için tabanı olan (azami ses bitrate + pay) denetleyici benimsenir; değilse Cubic kalır. Sonuç ADR-001'e ek olarak işlenir.
- **Reddedilenler:** webrtc-rs / str0m (ICE+DTLS+SDP yükü; jitter buffer/codec/APM vermez); Noise + kendi paket formatı (özel güvenli transport tasarımı).
- **Fallback:** `iroh` 1.x (`Builder::empty()`, relay ve portmapper kapalı) — yalnızca kullanıcı kendi relay'ini barındırırsa. Ağ katmanı `Transport` trait'i arkasında.

## Doğrulama
T000/S2: bozma altında datagram + tıkanıklık penceresi ölçümü ve karar kuralı; ham açık anahtar desteği. T004: doğrulayıcı negatif testleri, tampon dolunca en eskinin atıldığının testi, sıfır dış istek paket yakalaması.

## Değişiklik kaydı
- 2026-12-06: İlk sürüm (plan revizyon 4).
- 2026-12-07: T000 S1/S2 sonucu işlendi (aşağıdaki ek).

## Ek A — T000 S1/S2 sonucu (2026-12-07)
Kanıt: dal `t000/net`, `spikes/s1-quinn-dial/RESULT.md`, `spikes/s2-datagram-cc/RESULT.md`; CI koşuları 47704716362, 47706169358; bağımsız inceleme: KRİTİK/YÜKSEK yok. **Tüm sayılar GitHub-hosted runner + loopback + süreç içi bozma vekilinde ölçüldü; PC-A, gerçek LAN/Wi-Fi değil.**

**Karar (karar kuralı tetiklendi):** RTT 200 ms + %5 kayıpta gönderim tamponunda atılan frame oranı 12/12 ölçümde > %1 (%1.33–%4.87; tampon 3 ve 5 frame). → **Ses için tabanı olan özel tıkanıklık denetleyicisi (`congestion_controller_factory`) benimsendi; sahibi T004.** Sınırlar: (1) spike'taki 16000 B taban bir test değeridir, ürün değeri T004'te gerekçesiyle seçilir; (2) pencere tabanı 2 s takılmayı **çözmez** (tabanla %6.4–%12.1 atım) — takılma sonrası toparlanma ayrı ele alınır (T009); (3) quinn'in tokio tabanlı zamanlayıcılarının etkisi pencere etkisinden ayrıştırılmadı → karar gerçek ağda (T007) yeniden ölçülür.

**Zorunlu ayarlara eklenenler:**
- `datagram_send_buffer_size = N × (yük + 32 B)` (quinn-proto muhasebesi `payload + size_of::<Datagram>()`; kaynak + çalışma zamanı).
- 0-RTT/bilet için quinn'in hazır `ServerConfig::with_single_cert` yolu **kullanılmaz** (0-RTT açık gelir). Özel `rustls` yapılandırması: sunucuda `max_early_data_size = 0`, `send_tls13_tickets = 0`; istemcide `enable_early_data = false`, `Resumption::disabled()`. Kontrol sunucusuyla karşılaştırmalı test T004'e taşınır.
- **RFC 7250 ham açık anahtar quinn 0.11.12 + rustls 0.23.48 ile uçtan uca çalışıyor → tercih edilen kimlik biçimi** (X.509 ayrıştırması yok). "DOĞRULANMADI" kalemi kapandı.
- Ölçülen yük: QUIC ek yükü 29–36 B (ACK eklentisiyle en sık 36 B), CID 8 B (istemcinin ilk DCID'i 20 B). 64 kbps profilde tel hızı ≈ 92.8 kbps (IPv4) / 100.8 kbps (IPv6) — ARCHITECTURE §3 tahmini (89.6/97.6) buna göre güncellenir.

**T004 için bağlayıcı notlar:**
- `Connection::send_datagram` quinn içinde mutex alır → TX sıcak yolundan doğrudan çağrılmaz; TX thread'i → sınırlı kilitsiz kuyruk → ağ runtime'ı (ARCHITECTURE §2 zaten böyle).
- 20 ms ses saati tokio zamanlayıcısına bağlanmaz (runner'da `tokio::time::sleep(1 ms)` p50 ≈ 15.8 ms).
- TLS 1.3'te istemci, sunucunun istemci sertifikasını reddetmesinden **önce** "bağlandı" görür → katılımcı tarafı el sıkışmanın bitmesini doğrulama saymaz; Auth yanıtını/ilk kontrol mesajını bekler.
- Kontrol akışında yanıt yazıldıktan sonra son `Connection` tutamacı düşürülmez (yanıt kaybolur).
- Zorunlu negatif test: sabitlenmiş SPKI'yi sunup **başka anahtarla imzalayan** eş reddedilir (spike'ta yapılmadı).

**Açık karar — kripto sağlayıcı:** rustls 0.23.48 `crypto::ring::default_provider`'ı deprecated işaretledi ("no support for post-quantum algorithms"); `clippy -D warnings` kapısını bozar. T001'de karar: (a) sağlayıcıyı `CryptoProvider` olarak açıkça kurup deprecated yardımcıyı çağırmamak, (b) gerekçeli `#[allow(deprecated)]`, (c) `aws-lc-rs`'e geçiş (cmake/NASM derleme yükü; lisans listesi). Varsayılan öneri (a)/(b) ile `ring`'de kalmak; T001 implementer'ı (a)'nın mümkün olup olmadığını raporlar. **T001 sonucu (kaynak okundu, derlenip denenmedi):** rustls 0.23.48'de `cipher_suite`, `kx_group`, `sign::any_supported_type` açık; `Ring` (SecureRandom/KeyProvider) tipi ve `SUPPORTED_SIG_ALGS` özel → tam açık kurulum (a) mümkün ama yapıştırıcı kod ister. **Karar (T004):** tek bir yardımcı fonksiyonda gerekçeli `#[allow(deprecated)]` ile `default_provider()` çağrılır, ardından `cipher_suites` TLS 1.3 ve `kx_groups` X25519 ile daraltılır, `builder_with_provider` ile açıkça verilir. `aws-lc-rs`'e geçilmez.
