# T000 / S2 — sonuç

**Durum: IMPLEMENTED. ADR-001 karar kuralı: ÖZEL DENETLEYİCİ GEREKLİ (> %1).** ADR-001'in kendi karar kuralının öngördüğü dal tetiklendi. Bu sonuç ADR-001'i geçersiz kılmaz, ADR'ye ek olarak işlenmesi gerekir.
Tüm sayılar **CI runner'da loopback + süreç içi bozma vekili** ile alındı; gerçek LAN, Wi-Fi ya da PC-A değil.

## Ortam
- Donanım: GitHub-hosted windows-latest runner (paylaşımlı vCPU; PC-A değil) — AMD EPYC 7763, 1 çekirdek / 2 mantıksal, 8 GB.
- OS: Microsoft Windows Server 2025 Datacenter 10.0.26100 (build 26100). rustc 1.100.1.
- Sürümler: quinn 0.11.12, quinn-proto 0.11.19, quinn-udp 0.5.16, rustls 0.23.48 (ring, std; tls12 kapalı), rustls-webpki 0.103.17, ring 0.17.14, rcgen 0.13.2, tokio 1.54.1.
- Koşular:
  - run 1 `47704716362`: 10 senaryo.
  - run 2 `47706169358`: aynı senaryolar, karar senaryoları ikinci tohumla tekrarlandı; senaryo indeksleri kaydığı için diğer senaryoların tohumları da değişti. https://github.com/msbayindir/SefaVoice/actions/runs/47706169358
- Ağ: yalnızca `127.0.0.1`, dış istek yok.

## Yöntem
- Sahte ses akışı:
  - 64 kbps / 20 ms.
  - Frame başına 168 B yük (sıra no + gönderim zamanı + dolgu); 50 frame/s, **iki yönde aynı anda**.
  - Gönderici ayrı bir OS thread'inde mutlak takvimle çalışır (`std::thread::sleep`).
  - `send_datagram` (bekleyen sürüm değil) kullanılır.
- Bozma: süreç içi UDP vekili `A ↔ vekil ↔ B`.
  - Yön başına sabit tek yön gecikme (RTT/2).
  - Tohumlu kayıp: Bernoulli ya da Gilbert-Elliott patlaması.
  - 2 s takılma, iki kip: **at** (paketler atılır) ve **tut** (paketler takılma sonuna kadar bekletilip birlikte bırakılır).
  - Kayıp ve takılma bağlantı kurulduktan 600 ms sonra devreye girer.
- Tampon: `datagram_send_buffer_size = N × (168 + 32)` B. Buradaki 32 B, çalışma zamanında ölçülen `Datagram` nesnesi muhasebesidir (aşağıya bakın).
- Ölçüm:
  - **gönderim tamponu atımı** = uygulamanın başarıyla verdiği − `stats().frame_tx.datagram`
  - **ağ kaybı** = gönderen `frame_tx.datagram` − alıcı `frame_rx.datagram`
  - Tek yön gecikme paylaşılan saatle ölçüldü.
  - "Etkin kayıp (60 ms JB)" = hiç gelmeyen + en küçük gecikme + 60 ms'den geç gelen frame oranı.
- Gönderici uyanma gecikmesi her senaryoda kaydedildi; runner CPU açlığını ayırt etmek için kullanıldı.

## Çalışma zamanı denetimleri (run 1 ve run 2: 7/7 GEÇTİ)
| Denetim | Sonuç | Kanıt |
|---|---|---|
| RFC 7250 ham açık anahtar, quinn ile uçtan uca | GEÇTİ | iki taraf eşin 44 B SPKI'sini görüyor; iki yönde datagram ping/pong; ALPN eşleşti |
| RPK + yanlış sabitlenmiş anahtar | GEÇTİ | hata 49 `ApplicationVerificationFailure` |
| RPK ile X.509 karşılaşması (düşürme yok) | GEÇTİ | hata 40 `IncorrectCertificateTypeExtension` |
| Ürün yapılandırması: TLS 1.3 + ALPN `sefavoice/1` | GEÇTİ | iki tarafta `Some("sefavoice/1")` |
| Ürün sunucusu bilet ve 0-RTT vermiyor | GEÇTİ | `tickets_received=0`, `zero_rtt_possible=false` |
| Kontrol: quinn/rustls varsayılan sunucusu bilet ve 0-RTT veriyor | GEÇTİ | `tickets=2`, `0-RTT accepted=true` (ölçüm yöntemi duyarlı) |
| Ürün istemcisi 0-RTT denemiyor | GEÇTİ | `zero_rtt_possible=false` |

Ürün ayarı:
- **Sunucu:** `max_early_data_size=0`, `send_tls13_tickets=0`, `NoServerSessionStorage`.
- **İstemci:** `enable_early_data=false`, `Resumption::disabled()`, yalnızca TLS 1.3.

## Telde ek yük ve CID (run 1 ve run 2 aynı)
- Datagram tampon muhasebesi: frame başına **32 B** (`size_of::<quinn_proto::Datagram>()` ile çalışma zamanında ölçülen `1 MiB − datagram_send_buffer_space()` eşit). Ayar formülü: `N × (yük + 32)`.
- `max_datagram_size` loopback'te 1414 B. Yol MTU'su `current_mtu` 1452.
- 168 B yükte datagram taşıyan 1-RTT UDP yükü **197–204 B**, yani **29–36 B QUIC ek yükü**. ACK eklentisiyle **36 B en sık**:
  - run 2: 204 B × 887, 203 B × 68, 197 B × 44
  - run 1: 204 × 844, 203 × 80, 197 × 73
  - Ayrıca 32–34 B'lık yalnız-ACK paketleri var.
  - Alt sınır 29 B (197 B), paketin ACK taşımadığı durumdur.
- Tel hızı (en sık boyutla, 50 paket/s): IPv4+UDP **92.8 kbps**, IPv6+UDP **100.8 kbps**.
- CID: uzun başlıklarda DCID/SCID = **8/8 B** (quinn varsayılanı). İstemcinin ilk Initial paketinde DCID 20 B (rastgele, sunucu seçene kadar).

## Senaryolar
Tampon atımı A→B / B→A, payda 50 frame/s × süre:

| Senaryo | Tampon | run 1 | run 2 | Ağ kaybı (frame, run 2) | Not |
|---|---|---|---|---|---|
| clean | 5 | 0% / 0% | 0% / 0% | 0 / 0 | p99 tek yön 0.3 ms |
| RTT 50 + %1 | 5 | 0% / 0% | 0.53% / 0.07% | 17 / 11 | run 2'de gönderici uyanma p95 ~17 ms (runner gürültüsü) |
| **RTT 200 + %5** | **5** | **2.50% / 1.63%** | **1.47% / 1.33%** | 149 / 164 | karar senaryosu |
| **RTT 200 + %5** | **3** | **4.87% / 4.60%** | **4.40% / 3.23%** | 163 / 135 | karar senaryosu |
| **RTT 200 + %5 (tohum 2)** | **5** | — | **2.27% / 2.90%** | 161 / 175 | karar senaryosu |
| **RTT 200 + %5 (tohum 2)** | **3** | — | **2.97% / 2.93%** | 120 / 129 | karar senaryosu |
| RTT 50 + patlama (GE, ort. %5, ort. 5 paket) | 5 | 1.07% / 1.47% | 6.40% / 5.93% | 108 / 54 | tohum değişti; varyans yüksek |
| RTT 200 + patlama | 5 | 0.13% / 0% | 10.87% / 9.67% | 75 / 79 | tohum değişti; varyans yüksek |
| RTT 50 + 2 s takılma (at) | 5 | 8.73% / 9.27% | 9.07% / 8.47% | 65 / 65 | 2 s = 100 frame = %6.7, kaçınılmaz |
| RTT 50 + 2 s takılma (tut) | 5 | 13.1% / 13.3% | 2.13% / 3.20% | 0 / 0 | p99 tek yön ~1.7–1.8 s; tutulan paketler gecikmiş teslim |
| RTT 200 + %5 + **taban** (16000 B) | 5 | 0.73% / 0.67% | **0% / 0%** | 149 / 135 | Cubic + asgari pencere tabanı |
| RTT 50 + 2 s takılma (at) + taban | 5 | 6.47% / 6.40% | 12.07% / 12.07% | 85 / 85 | taban takılmaya yardım etmiyor |

**Karar kuralı** (RTT 200 + %5 kayıpta tampon 3 ve 5 frame; ağ kaybının ötesinde gönderim tamponunda atılan frame oranı):
- run 1: azami **%4.87**
- run 2: azami **%4.40**
- Yön ve tohum bazında 12 ölçümün tamamı %1.33 ile %4.87 arasında, hepsi > %1.
- Sonuç: **ÖZEL_DENETLEYİCİ_GEREKLİ.**

**Karar sonucunun sınırları:**
- Ölçüm yalnızca GitHub runner + loopback + süreç içi vekil ile yapıldı. Gerçek ağ, Wi-Fi ve PC-A yok.
- quinn'in pacer ve kayıp/PTO zamanlayıcıları tokio üzerinde çalışıyor. Runner'da `tokio::time::sleep(1 ms)` p50 15.8 ms (her iki koşuda ~15.8 ms).
  - Zamanlayıcı kabalığının atıma katkısı, pencere etkisinden **ayrıştırılmadı**.
  - Gönderici thread'inin uyanma gecikmesinin düşük olması yalnızca uygulama tarafını temize çıkarır, quinn'in iç zamanlayıcılarını değil.
  - Yüksek çözünürlüklü zamanlayıcılı bir makinede oran farklı olabilir.
- Taban denemesi tek senaryo ve tek tampon boyutuyla yapıldı (RTT 200 + %5, tampon 5 frame). Tampon 3 frame ve diğer koşullar tabanla denenmedi.
- Taban 2 s takılmayı çözmüyor (RTT 50, "at" kipi):
  - tabansız %8.73/%9.27 (run 1), %9.07/%8.47 (run 2);
  - tabanla %6.47/%6.40 (run 1), %12.07/%12.07 (run 2).
- 16000 B taban bir **test değeridir**; ürün değeri değildir.

Gürültü denetimi:
- Run 1'in buf5 senaryosunda gönderici uyanma gecikmesi p95 21 ms idi (runner CPU açlığı).
- Run 2'nin dört karar senaryosunda bu değer p99 < 1 ms idi; atım oranları yine de %1.33–%4.40.
- Yani atımın kaynağı zamanlayıcı ya da CPU değil, Cubic penceresidir:
  - pencere ~2.9–3.4 kB'a iniyor;
  - 60 s'de 97–134 tıkanıklık olayı oluyor (Cubic karar senaryoları; run 1: 114–128, run 2: 97–134).
- Aynı koşulda Cubic'e 16000 B taban eklenince atım %0–%0.73'e düştü. Bu, ADR-001'deki "tabanı olan denetleyici" çözümünün yönünü doğruluyor. Taban değeri (16000 B) bir test değeridir, ürün ayarı değil.

Ek gözlemler:
- **Etkin ses kaybı:** RTT 200 + %5 koşulunda 60 ms jitter buffer ile %7–%14. Bunun kaynakları:
  - ağ kaybı (~%5);
  - tampon atımı;
  - pencere kuyruğu yüzünden geç gelen frame'ler: Cubic'te p95 tek yön 141–163 ms, tabanla 100.8 ms (taban p95/p99'u temel gecikmeye çekti).
- **2 s takılma:** "at" kipinde atım takılmadaki frame'lerden fazla (~130 > 100). Kurtarma da kayıp üretiyor; taban bunu iyileştirmedi, run 2'de kötüleştirdi.
  - "Tut" kipinde tampon en eskiyi atarak davrandı (doğru davranış: eski ses atılır).
  - Tutulan paketler 1.7 s gecikmeyle geldi; bunlar jitter buffer'da atılmalı (T009 konusu).
- **Patlama senaryoları:** varyans yüksek (run 1 ile run 2 arası 0.1% ↔ 10.9%). Tek koşuya dayanarak sayı verilmemeli; daha çok tohum gerekli.
- **Zamanlayıcı kalibrasyonu (Windows Server 2025 runner):**
  - `tokio::time::sleep(1 ms)` ortalama 14.4 / 13.6 ms, p50 ~15.8 ms (~15.6 ms tick).
  - `std::thread::sleep(1 ms)` ortalama 1.5 ms.
  - 20 ms ses saati için tokio zamanlayıcısı **kullanılmamalı**.

## Doğrulanamayanlar ve sınırlar
- Gerçek LAN, Wi-Fi, iki NAT ve PC-A ölçülmedi. Vekil, gerçek kuyruk ya da bant genişliği darboğazı modellemiyor; yalnızca gecikme, kayıp ve takılma var.
- Özel denetleyici yalnızca "Cubic + pencere tabanı" sarmalayıcısıyla (`src/cc.rs`) denendi. Ürün denetleyicisinin tasarımı ve tabanın değeri ölçülmedi.
- `Connection::send_datagram` quinn içinde bağlantı mutex'i alır. Sıcak yolda (TX thread'i) çağrılması bir kilit demektir (kaynak: quinn 0.11.12 `connection.rs`). Ürün TX tasarımında dikkate alınmalı (T004).

## ADR önerileri (karar Fable'ın)
1. **ADR-001 eki:** karar kuralı ölçüldü; > %1 (runner loopback'te %1.33–%4.87). `congestion_controller_factory` ile ses için tabanı olan denetleyici benimsenmeli. Taban değeri T004'te azami ses bitrate'i + pay olarak belirlenmeli (spike 16000 B ile %0–%0.73 verdi).
2. **ADR-001 "Zorunlu ayarlar":** `datagram_send_buffer_size`, `N × (yük + 32 B)` olarak hesaplanmalı. Ölçülen ek yük: 29–36 B QUIC (8 B CID dahil; ACK eklentisiyle 36 B en sık) ve IPv4'te 64 kbps yük için ~93 kbps tel hızı (en sık boyutla).
3. **ADR-001 / bağımlılık:** rustls 0.23.48, `crypto::ring::default_provider`'ı **deprecated** işaretledi ("no support for post-quantum algorithms"). `cargo clippy -D warnings` kapısında hata olur.
   - Seçenekler:
     - 0.23.48 öncesine sabitlemek (hangi sürümün uygun olduğu DOĞRULANMADI);
     - gerekçeli `#[allow(deprecated)]`;
     - sağlayıcı kararını gözden geçirmek (ADR-001'in "ring" seçimi; Fable kararı).
4. **Ürün kuralları (ARCHITECTURE/T004):**
   - 20 ms ses saati tokio zamanlayıcısına bağlanmamalı.
   - QUIC istemcisi el sıkışma bitti diye eşi doğrulanmış saymamalı; TLS 1.3'te istemci tarafı sunucunun istemci sertifikası reddinden önce "bağlandı" görür (S1 bulgusu).
