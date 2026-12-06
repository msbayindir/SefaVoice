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
