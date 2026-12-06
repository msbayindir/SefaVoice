# T000 — Risk spike'ları (Faz 0)

**Durum:** PLANNED

## Amaç
Arayüzler dondurulmadan önce mimariyi geç aşamada geçersiz kılabilecek altı bilinmeyeni atılabilir kodla ölçmek ve ADR'leri sonuçla güncellemek için veri üretmek.

## Kapsam dışı
Üretim kodu, workspace yapısı, hata işleme cilası, UI. Spike kodu ürüne taşınmaz.

## Önkoşullar
Kodlama onayı; Rust stable + MSVC Build Tools + cmake; `git init` izni (isteğe bağlı).

## Bağımlı görevler
Yok. T001 bu görevin sonuçlarını bekler.

## Yetkili dosyalar/modüller
Yalnızca `spikes/s1-…/` … `spikes/s6-…/` (her biri bağımsız küçük Cargo projesi) ve `spikes/README.md` (sonuçlar).

## İlgili ADR
[001](../adr/ADR-001-transport.md), [002](../adr/ADR-002-baglanti-ve-davet.md), [003](../adr/ADR-003-windows-ses.md), [004](../adr/ADR-004-codec.md), [005](../adr/ADR-005-dsp-ve-ai.md), [007](../adr/ADR-007-gui-ve-girdi.md)

## Beklenen davranış ve arayüz sözleşmesi
| Spike | Yapılacak | Karar kuralı |
|---|---|---|
| S1 | quinn: tek UDP soketinde sunucu+istemci; iki uç eşzamanlı arar; çapraz bağlantı tekilleştirme (küçük anahtarın başlattığı kalır); HMAC Auth'un "ilk Auth daveti anahtara bağlar, aynı anahtardan ikincisi kabul" kuralıyla tam bir kez etkili olması | LAN'da 100/100 denemede tam bir bağlantı + tek etkili Auth. NAT ölçütü (15 s içinde ≥9/10) yalnızca CGNAT/simetrik olmadığı doğrulanmış NAT çiftinde bağlayıcı; değilse "sonuçsuz". Başarısızlıkta sıra: ham prob sarmalayıcısı → iroh → punch kapsam dışı |
| S2 | quinn datagram 50 pkt/s; süreç içi bozma (RTT 200 ms, %5 kayıp; ayrıca 2 s takılma); 3–5 frame'lik gönderim tamponu; pencere/pacer yüzünden atılan frame sayımı. Ayrıca: rustls ham açık anahtarın (RFC 7250) quinn ile kullanılabilirliği; özel doğrulayıcı ile Ed25519 sabitleme | Ağ kaybı ötesinde atılan frame > %1 → özel tıkanıklık denetleyicisi benimsenir |
| S3 | eframe 0.38 (glow ve wgpu): görünür-boşta / küçültülmüş / gizli / yok edilmiş + tray; tray'den geri getirme; her durumda CPU ve GPU | Gizli/yok edilmiş durumda <%0.2 tek çekirdek ve GPU etkinliği yok olan yaklaşım seçilir |
| S4 | Opus: uygulama (VOIP/AUDIO) × bitrate (24–96 kbps) × FEC (0/1) × packet_loss_perc için TOC baytından mod histogramı; encode/decode µs | Kalite ve Dayanıklı profillerinin gerçek modları kaydedilir |
| S5 | sonora (HPF+NS+AGC2, AEC3 açık/kapalı) ve DeepFilterNet3'ü tract ile yükleyip 48 kHz dosyada frame başına süre; mümkünse PC-B'de de | DFN3 tract'te yüklenmezse `ort` statik bağlama denenir; o da olmazsa aday listesinden düşer |
| S6 | cpal ve wasapi-rs ile mic→kulaklık loopback; kablo ya da click ile gecikme; Default/Communications × RAW; diğer uygulamaların kısılıp kısılmadığı (ducking); IAudioClient3 erişilebilirliği | wasapi-rs birincil kalır mı; kategori ve ducking varsayılanı |

## Güvenlik / gerçek zamanlı sınırlar
Spike'lar yalnızca loopback ve kendi LAN'ında çalışır; dış sunucuya (STUN dahil) istek yok. Firewall/modem ayarı değiştirilmez. Gerçek anahtar/sır üretilmez (test anahtarları).

## Testler ve ölçüm yöntemi
Her spike sonuçlarını `spikes/README.md`'ye [PERFORMANCE §1](../PERFORMANCE.md) kayıt kuralıyla yazar: ortam, komut, ham sayılar, tekrar sayısı.

## Kabul kriterleri
- [ ] Altı spike'ın her biri için: çalıştırıldı / çalıştırılamadı (nedeniyle) ve karar kuralının sonucu yazılı.
- [ ] S1 çıktısı N7'yi (çapraz bağlantı + davet tüketimi) açıkça sınıyor.
- [ ] ADR'lerde değişmesi gereken her nokta "ADR değişiklik önerisi" olarak listeli (ADR'leri Fable günceller).
- [ ] Hiçbir spike ürün dizinlerine dosya yazmadı.

## Reviewer checklist
- Sayılar gerçekten çalıştırılmış komut çıktısına mı dayanıyor? Ortam kaydı tam mı?
- "Sonuçsuz" olanlar başarı gibi sunulmuş mu?
- Dış ağ isteği yapan kod var mı?

## Geri alma yöntemi
`spikes/` dizini silinir. Bkz. [README](README.md).

## Rapor formatı
[README](README.md) ortak format + spike başına sonuç tablosu.
