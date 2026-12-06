# T000 / S1 — sonuç

**Durum: IMPLEMENTED (loopback ölçütü GEÇTİ; iki-NAT ölçütü ÇALIŞTIRILAMADI).**
**CI runner'da loopback; gerçek LAN değil.** Yerel derleme/koşu yapılmadı (PC-A'da Smart App Control, os error 4551); tüm derleme ve koşular GitHub Actions'ta.

## Ortam
- Donanım: GitHub-hosted windows-latest runner (paylaşımlı vCPU; PC-A değil) — AMD EPYC 7763, 1 çekirdek / 2 mantıksal, 8 GB.
- OS: Microsoft Windows Server 2025 Datacenter 10.0.26100 (build 26100). rustc/cargo 1.100.1.
- Ağ: yalnızca `127.0.0.1`; dış istek yok; anahtarlar çalışma anında üretilen test anahtarları.
- Sürümler (Cargo.lock): quinn 0.11.12, quinn-proto 0.11.19, quinn-udp 0.5.16, rustls 0.23.48 (`ring`, `std`; `tls12` kapalı), rustls-webpki 0.103.17, ring 0.17.14, rcgen 0.13.2, subtle 2.6.1, tokio 1.54.1, rand 0.8.8. Bağımlılık ağacında aws-lc-rs yok (`cargo tree`).
- Koşular: run 1 `47704716362` (commit 634faf4), run 2 `47706169358` (commit 18f5467) — https://github.com/msbayindir/SefaVoice/actions/runs/47706169358 . Sonuçlar aşağıda run 2'den; run 1 farkları belirtilmiştir.

## Yöntem
- Her denemede iki `quinn::Endpoint` (her biri **tek UDP soketi**, aynı anda sunucu + istemci), iki tarafta da sabitlenmiş Ed25519 anahtarı. Bir `Barrier` sonrası iki taraf birbirini **aynı anda** arar (set A: 0 ms; set B: her taraf 0–30 ms rastgele gecikme, tohumlu). Her deneme yeni anahtar çifti.
- Çapraz bağlantı kuralı: **sözlükbilimsel olarak küçük açık anahtarın başlattığı bağlantı yaşar**; diğer bacak `DUP_CLOSE` ile kapatılır. Her bacakta Auth hemen başlar (en kötü durum: tekilleştirmeden önce).
- Rol: host = davet sahibi (`InviteState`), joiner = davet + host anahtarı. Auth: bi-stream üzerinden `HMAC-SHA256(K_invite, PROTO_VERSION(1 B, =1)‖"host"‖host_pk‖"joiner"‖joiner_pk‖session_id‖K)` (sıra `src/auth.rs::auth_msg` ile aynı), `K = TLS exporter("EXPORTER-SefaVoice-pair-v1", session_id)`. Eşin anahtarı yalnızca TLS oturumundan alınır.
- Deneme başına ölçüt: iki tarafta tam 1 canlı bağlantı, ikisi **aynı bağlantı** (ayrı exporter etiketiyle eşitlik), yaşayan bağlantıyı küçük anahtar başlatmış, `binds == 1`, eşleşme == 1, joiner Auth kabul.

## Sonuçlar (run 2)
| Deneme seti | Geçen | İki tarafta 2 bacak | 2. Auth (aynı anahtar) görüldü | binds==1 | eşleşme==1 | host anahtarı küçük | ms ort/maks |
|---|---|---|---|---|---|---|---|
| simultaneous_0ms | **100/100** | 100 | 26 | 100 | 100 | 50 | 418 / 428 |
| offset_0_30ms | **100/100** | 100 | 38 | 100 | 100 | 48 | 420 / 459 |

Run 1: aynı iki set 100/100 ve 100/100 (ms ort/maks 425/775 ve 427/530). Her denemede iki tarafta da iki bacak oluştu (gerçek eşzamanlı arama); host anahtarının küçük/büyük olduğu durumlar ~yarı yarıya dağıldı (iki yön de sınandı). "2. Auth görüldü" = kaybeden bacakta da Auth işlendi ve N7 kuralıyla `accepted-same-key` döndü; buna rağmen `binds == 1` her denemede.
(ms: deneme başına toplam süre; tekilleştirme toleransı ve yerleşme beklemeleri dahil. El sıkışma süresi olarak okunmamalı.)

**S1 ölçütü (100/100 eşzamanlı aramada tam bir bağlantı + tek etkili Auth): GEÇTİ** (run 1 ve run 2).

### TLS / N7 denetimleri (run 2: 12/12 GEÇTİ)
| Denetim | Sonuç | Kanıt |
|---|---|---|
| pinned_server_rejects_unknown_client_key | GEÇTİ | sunucu `invalid peer certificate: ApplicationVerificationFailure`; istemci el sıkışmayı bitirdi, sonra eş tarafından kapatıldı (TLS 1.3'te beklenen) |
| client_rejects_unexpected_server_key | GEÇTİ | iki taraf hata 49 |
| alpn_mismatch_rejected | GEÇTİ | hata 120 `no_application_protocol` |
| non_ed25519_client_rejected_in_invite_mode | GEÇTİ | sunucu hata 116 `peer sent no certificates` (CertificateRequest yalnızca ED25519 şeması ilan ettiği için ECDSA istemci sertifika göndermedi) → kapatıldı. **Not:** bu denetim gerçekte "istemci sertifika göndermedi" yolunu sınar; doğrulayıcının Ed25519 dışı SPKI'yi reddetmesi yalnızca birim testte (`tlsconf.rs`) sınandı |
| pinned_both_roles_positive_exporter_alpn | GEÇTİ | exporter eşit, iki taraf da eşin anahtarını TLS'ten doğru görüyor, ALPN `sefavoice/1` |
| n7_first_auth_binds_invite | GEÇTİ | `accepted-first` |
| n7_second_auth_same_key_accepted | GEÇTİ | `accepted-same-key` |
| n7_other_key_with_valid_secret_rejected | GEÇTİ | `rejected-other-key` |
| auth_replay_on_other_connection_rejected_channel_binding | GEÇTİ | başka bağlantıda tekrar oynatılan etiket `rejected-bad-mac` (exporter kanal bağlaması) |
| n7_invite_bound_exactly_once | GEÇTİ | binds=1 |
| failed_auth_closes_connection | GEÇTİ | başarısız Auth sonrası iki bağlantı da kapandı |
| five_bad_macs_burn_invite | GEÇTİ | 5 hatalı MAC sonrası geçerli Auth `rejected-burned` |

Run 1'de 4 denetim KALDI; ikisi ölçüt hatasıydı, ikisi test koşum kodu hatası (ürün davranışı değil). İkisi de run 2'de düzeltildi:
1. TLS 1.3'te istemci el sıkışması, sunucu istemci sertifikasını doğrulamadan biter. Bu nedenle "istemci hata vermeli" ölçütü yanlıştı. Yeni ölçüt: sunucu hata verir **ve** istemci bağlantısı 2 s içinde eş tarafından kapanır. **Ürün dersi:** istemci tarafı `Connecting` tamamlandı diye bağlantıyı "doğrulanmış" saymamalı. Eş doğrulaması host tarafında biter; joiner Auth yanıtını (ya da ilk uygulama mesajını) beklemeli.
2. N7 test sunucusu `host_auth` sonrası son `Connection` tutamacını düşürüyordu. quinn bu durumda bağlantıyı hemen kapatır ve 1 baytlık kabul yanıtı kaybolur (`no-reply`). **Ürün dersi:** kontrol akışında yanıt yazıldıktan sonra tutamaç, eş kapatana kadar tutulmalı.

### Sınırlar (bağımsız inceleme sonrası eklendi)
- **Yalnızca iki bacaklı yol sınandı.** 200/200 denemenin hepsinde iki tarafta da tam iki bacak oluştu. Hiç çalışmayan, dolayısıyla sınanmayan yollar:
  - yedek yol (`FALLBACK_WAIT`, tercih edilen bacak gelmeden yedeğin kullanılması);
  - aynı yönde birden çok bacak (`nat` kipindeki 500 ms yeniden arama).
- **Bilinen boşluk** (`src/main.rs` 301–335): tercih edilen bacak bir tarafa geç gelirse, iki taraf farklı bacakları kapatıp bağlantısız kalabilir. Örnek akış:
  - bir taraf yedeği tutar, pencere ya da `FALLBACK_WAIT` dolar;
  - diğer taraf tercih edileni seçip yedeği `DUP_CLOSE` ile kapatır;
  - pencereden sonra gelen bacaklar da kapatılır.
  Ürün kuralı ADR-002'de genişletilecek; bu spike sonucu o durumu kapsamaz.
- **Sabitlenmiş SPKI + başka anahtarla imza negatif testi YAPILMADI.** SPKI'si beklenen anahtar olan, ama CertificateVerify imzası başka bir anahtarla atılmış el sıkışma sınanmadı. Bu test **T004'te zorunlu**.
- **Çıkış kodu ve iş sonucu:**
  - `offset_0_30ms` (kaydırmalı) seti S1 çıkış koduna girmiyor. Çıkış kodu = eşzamanlı set + TLS + N7 denetimleri; kaydırmalı set yalnızca JSON'a ve özete yazılıyor.
  - Workflow'daki koşu adımları `continue-on-error: true` olduğu için GitHub iş sonucunun "success" görünmesi **kanıt değildir**. Run 1, S1 adımı exit 2 verdiği halde "success" göründü. Kanıt, artifact'taki `s1-result.json`, `s1-summary.md` ve `s1-stdout.txt`'dir.
- **Spike'a özgü sapmalar (ürüne taşınmaz):**
  - bacak olay kanalı sınırsız (`tokio::sync::mpsc::unbounded_channel`, `src/main.rs`);
  - Auth zaman aşımında host bağlantıyı kapatmıyor, yalnızca görevden çıkıyor;
  - PKCS#8 anahtar baytları bellekte sıfırlanmıyor (zeroize yok).

### Doğrulanamayanlar
- **TLS 1.2 yolu (`verify_tls12_signature` → hata) çalışma zamanında sınanamadı:** `DigitallySignedStruct::new` rustls'te `pub(crate)`. Ayrıca rustls QUIC'te TLS 1.2'yi hiç önermez ve `tls12` özelliği kapalı. Kaynakta hata döndürdüğü görülür; test edilmedi.
- Sabit zamanlı karşılaştırma `subtle::ConstantTimeEq` ile yapılıyor (ring'in `constant_time` modülü 0.17'de deprecated). Zamanlama ölçülmedi.

## İki-NAT ölçütü: ÇALIŞTIRILAMADI
İkinci PC / gerçek iki NAT yok; CI runner bunu sağlayamaz. Bu yüzden ölçüt hakkında hiçbir iddia yok.

### Elle koşu talimatı (kullanıcı için)
Program: `s1-quinn-dial.exe`. CI artifact'ı `spikes-net-results` içinde gelir (14 gün saklanır): `gh run download <run-id> -n spikes-net-results`. İmzasız bir exe'dir; Smart App Control açık olan PC'de çalışmaz.

1. Ön koşul: iki PC de farklı ev ağlarında olmalı. CGNAT/simetrik NAT olmadığı **önceden doğrulanmış** olmalı; bu spike bunu ölçmez, sonuç yalnızca böyle bir çift için geçerlidir. Modem, UPnP ve firewall ayarı değiştirilmez. Windows'un ilk çalıştırmada sorduğu "ağ erişimi" iznini kullanıcı kendisi verir ya da reddeder.
2. Her iki taraf da kendi sabit UDP portunu seçer (örnek 47000) ve diğerine **kendi genel IP:port** bilgisini güvenli bir kanaldan iletir. Program adres yazdırmaz ve loglamaz.
3. Aynı anda (±1 s) çalıştırın:
   - PC-1 (host): `s1-quinn-dial.exe nat --role host --bind 0.0.0.0:47000 --peer <PC2_GENEL_IP>:47000 --pass <ortak-test-parolasi> --window 15 --out out`
   - PC-2 (joiner): `s1-quinn-dial.exe nat --role join --bind 0.0.0.0:47000 --peer <PC1_GENEL_IP>:47000 --pass <ortak-test-parolasi> --window 15 --out out`
   - `--pass` yalnızca test anahtarlarını türetir (HMAC-SHA256); gerçek bir parola kullanmayın.
4. Her taraf 500 ms arayla yeniden arar (hole punching). Bir `NAT_RESULT role=... pass=... first_leg_ms=... legs=... alive=... auth_ok=...` satırı yazar ve `out/s1-nat-results.txt` dosyasına ekler.
5. Koşuyu 10 kez tekrarlayın. **Ölçüt:** ≥ 9/10 koşuda iki tarafta `pass=true`, yani 15 s içinde ilk bacak kuruldu, tam 1 canlı bağlantı kaldı ve Auth kabul edildi. Sonuç, iki ağın NAT türüyle birlikte raporlanır.

## Kaynak düzeyi notlar
- quinn-proto `peer_identity()`, rustls `peer_certificates()` değerini döndürür. Eşin anahtarı TLS oturumundan alınır ve bu çalışma zamanında doğrulandı (pozitif denetim).
- `ConnectError` metni adres içerebileceği için hiç yazdırılmıyor (`connect-error`).
- Spike derlemesinde uyarı: rustls 0.23.48 `crypto::ring::default_provider` için `#[deprecated(since = "0.23.48", note = "no support for post-quantum algorithms")]` diyor. Ürünün `-D warnings` kapısını etkiler: bkz. S2 RESULT §ADR önerileri.
