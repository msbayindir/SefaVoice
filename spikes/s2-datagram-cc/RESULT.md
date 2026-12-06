# T000 / S2 — sonuç (BLOCKED)

**Durum: ÇALIŞTIRILAMADI — ortam engeli (Windows Smart App Control).** Ayrıntı: `../s1-quinn-dial/RESULT.md` §Engel. Hiçbir S2 sayısı ölçülmedi; ADR-001 karar kuralı (>%1 ek atım) **sonuçsuz**.

## Kaynak düzeyinde gözlemler (kaynak okundu, çalıştırılmadı)
Kaynaklar: `~/.cargo/registry/src/.../quinn-proto-0.11.19`, `rustls-0.23.48`, `rustls-webpki-0.103.17` (cargo ile indirildi).

1. **RFC 7250 ham açık anahtar — rustls 0.23.48 TLS düzeyinde destekliyor:** `client/hs.rs` istemci `only_raw_public_keys()` / doğrulayıcı `requires_raw_public_keys()` doğruysa `client_certificate_types` / `server_certificate_types` uzantılarını `RawPublicKey` ile gönderir; sunucu tarafı `server/hs.rs`, `server/handy.rs`'te karşılığı var; `rustls-webpki` `rpk_entity.rs` ham anahtar varlığı sağlıyor. Bu yolda QUIC'e özgü bir engel kodda görülmedi; quinn-proto 0.11.19'da ham anahtara özel bir şey yok (rustls yapılandırmasını olduğu gibi kullanıyor). **quinn ile uçtan uca çalıştığı DOĞRULANMADI** (deneme derleme engeli yüzünden yapılamadı).
2. **QUIC'te TLS 1.2 yasak:** rustls `client/hs.rs`: `let forbids_tls12 = cx.common.is_quic() || ...` → QUIC bağlantısında TLS 1.2 hiç önerilmez. quinn ayrıca `QuicServerConfig`/`QuicClientConfig` dönüşümünde TLS 1.3 ister.
3. **0-RTT:** quinn-proto belgesi: `max_early_data_size` QUIC'te yalnızca 0 veya `u32::MAX` olabilir; quinn'in hazır `ServerConfig::with_single_cert` yolu `u32::MAX` (0-RTT açık) ayarlıyor → bizim yapılandırma özel `rustls::ServerConfig` ile `max_early_data_size = 0`, `send_tls13_tickets = 0`, istemcide `enable_early_data = false` + `Resumption::disabled()` olmalı (çalışma zamanında doğrulanmadı).
4. **Gönderim tamponu muhasebesi (ADR-001 "~3–5 frame" ayarını etkiler):** `connection/datagrams.rs`: tampon doluluğu `payload + size_of::<Datagram>()` (Datagram = `Bytes` sarmalayıcısı; x86_64'te tahminen 32 B, ölçülmedi) ile hesaplanır; `send(data, drop=true)` yerleşmeyene kadar `outgoing.pop_front()` (en eski) atar, yalnızca `trace!` log; **atılan datagram sayacı yok**. Ölçüm yöntemi: `uygulamanın gönderdiği − stats().frame_tx.datagram`. Ayar formülü: `N × (168 + size_of::<Datagram>())`, salt `N × 168` değil.
5. CID: quinn-proto `RandomConnectionIdGenerator` varsayılanı 8 B (kaynak). Telde başlık yükü ölçülmedi.
