# SefaVoice — mimari

Seçilen mimarinin thread/veri akışı, modüller, tel protokolü, el sıkışma, durum makinesi ve hata kurtarma tarifi. Kararların gerekçesi: [adr/](adr/). Bağlantı senaryoları: [ADR-002](adr/ADR-002-baglanti-ve-davet.md). Buradaki tüm sayılar tahmin veya hedeftir; ölçümler [PERFORMANCE.md](PERFORMANCE.md)'ye girer.

**Sahiplik** tablosu aşağıda §1'dedir; CLAUDE.md oraya bağlanır.

Numaralandırma notu: bu belgenin bölümleri [PLAN.md](PLAN.md) §3'ten gelir. Metin içindeki `§3.n` göndermeleri bu belgede `§n` demektir; `§5` ve `§7` gibi diğer göndermeler PLAN.md'nin bölümleridir.


## 1. Workspace ve dosya sahipliği
| Crate | İçerik | Sahip görev |
|---|---|---|
| `sv-core` | Trait'ler, frame tipi, sürümlü `Settings` şeması, hata ve metrik tipleri | T001 (**sözleşme dondurulur**) |
| `sv-audio-io` | `AudioBackend`, wasapi, sahte cihaz | T002; cihaz olayları modülü T011 |
| `sv-dsp-core` | Resampler, limiter, mono indirme | T003 |
| `sv-codec` | Opus sarmalayıcı | T003 |
| `sv-jitter` | Jitter buffer, kayma denetleyici | T003; uyarlama T009 |
| `sv-net` | `Transport`, quinn, kimlik, davet, keşif, bozma katmanı | T004; **T004 kabul edildikten sonra** tüm crate'in tek yazarı T010 (yanıt kodu, punch, aday güncellemesi) |
| `sv-secrets` | Sır deposu trait'i, DPAPI uygulaması, bellek içi sahte | T004 |
| `sv-engine` | `pipeline.rs` (T005), `session.rs` (T006; **T006 kabulünden sonra** tek yazar T010), `adapt.rs` (T009), `events.rs` (T011) | modül başına tek sahip |
| `sv-dsp` | sonora sarmalayıcı, zincirler, `NoiseSuppressor` | T008 |
| `sv-ai` | tract modelleri | T008 |
| `sv-platform` | Raw Input, tray, güç/ağ bildirimleri | T011 |
| `sv-app` | eframe UI | T006 (asgari), T012 |
| `sv-tools` | Araç başına ayrı ikili dosya | dosya başına tek sahip |

**Paylaşılan dosya kuralları:**
- T001 planlanan tüm bağımlılıkları `[workspace.dependencies]`'e yazar ve **her crate'in `Cargo.toml`, `lib.rs` ve modül bildirimlerini (boş modüllerle) önceden oluşturur**; sonraki bağımlılık, `Cargo.lock`, `lib.rs` ve crate `Cargo.toml` değişiklikleri **tek entegratör sırası (Fable'ın serileştirdiği, tek bir Opus ajanının uyguladığı birleştirme)** üzerinden girer.
- `sv-core` değişikliği "sözleşme değişikliği isteği" ile Fable onayından geçer.
- **`pipeline.rs`'e T005'ten sonra paralel görevler dokunmaz.** T005, `sv-core`'da tanımlı genişleme noktalarını uygular: TX aşama zinciri (`TxStage`; T008 DSP/NS'yi buraya takar), `EncoderControl` (T009 profil/FEC/bitrate), `JitterPolicy` (T009), `PipelineCommand` mesajları (T011: PTT kapısı, cihaz kaybında yeniden açma). Genişleme noktası yetmezse değişiklik entegratör sırasına girer; aynı anda tek yazar.
- Gelen ses için de genişleme noktası vardır: `RxStage` (T008 isteğe bağlı gelen işlemeyi ve "gönderen NS uyguladı" denetimini buraya takar).
- Kontrol mesajı tipleri (aday güncellemesi, yanıt kodu, alıcı raporu, bitrate ipucu dahil) T001'de `sv-core`'da dondurulur; bunların gönderme/alma tesisatını T004 `Transport` API'sinin parçası olarak kurar — T009 yalnızca bu API'yi tüketir, `sv-net`'e yazmaz.
- **Motor denetleyicisi `sv-engine/controller.rs` (sahibi T005):** `sv-core`'daki `EngineEvent` (ağ değişti, uykudan dönüldü, cihaz kayboldu…) ve `SessionCommand` (şimdi yeniden bağlan…) tiplerini yönlendirir. T011 yalnızca olay **yayar**; `session.rs`'teki işleyiciyi T006 iskelet olarak, T010 tam olarak yazar. Böylece T009/T011, T010'un dosyalarına dokunmaz.
- T009'un DRED ve kayma işi için `sv-codec` ve `sv-dsp-core` da T009'un yetki alanındadır (T003 kapalı).

## 2. Thread ve veri akışı
```mermaid
flowchart LR
  MIC[Capture thread\nWASAPI event, MMCSS] -- rtrb SPSC --> TX[TX pipeline thread, MMCSS\nmono/resample→DSP→NS→Opus enc]
  TX -- sınırlı kanal, dolunca en eskiyi at --> NET[Tokio ağ runtime\nquinn datagram + kontrol stream]
  NET -- sınırlı SPSC --> RX[RX pipeline thread, MMCSS\njitter buf→decode/PLC/FEC→limiter→resample+kayma]
  RX -- rtrb SPSC --> SPK[Render thread\nWASAPI event, MMCSS]
  SPK -- alt eşik: uyandır --> RX
  SPK -. zaman damgalı AEC referansı, SPSC .-> TX
  ENG[Engine denetleyici\ndurum makinesi, adaptasyon] <--> NET & TX & RX
  UI[UI thread - eframe] <-- kanal/atomik --> ENG
  PLAT[Platform thread\nRaw Input, tray, güç/ağ/cihaz] --> ENG
```
**Gerçek zamanlı kurallar:** callback ve sıcak yolda allocation, kilit, log, sistem çağrısı, ağ, model yükleme yok; tamponlar önceden ayrılmış ve sınırlı; debug'da `assert_no_alloc`; taşmada en eski ses atılır. **Taşma sözleşmesi (T001):** thread'ler arası kuyruk `rtrb` SPSC'dir; birikmeyi *tüketici* önler (hedef doluluğun üstündeki ve yaş eşiğini aşan en eski öğeleri atar ve sayar); kuyruk doluysa (yalnız tüketici durmuşsa) üretici yeni öğeyi beklemeden, sayaçla düşürür; hiçbir tarafta bloklama yok. **Uyandırma — KABUL EDİLEN İSTİSNA (kullanıcı onayı 2026-12-07):** kuyruğa yazan thread'in tüketiciyi frame/periyot başına bir kez, bloklamayan tek çağrıyla (`unpark`) uyandırması CLAUDE.md'deki "sıcak yolda sistem çağrısı yok" kuralına istisnadır. T002 (yakalama→TX) bunu kullanıyor, T004 (TX→ağ pompası) isteğe bağlı sunuyor; alternatifi 2 ms yoklamadır **Ölçüm (CI 47737241132, GitHub `windows-latest`, loopback, debug, 500 frame × 20 ms; kuyruğa giriş → alıcı; PC-A/PC-B değil):** uyandırmasız p50 8,17 ms / p99 16,16 ms / maks 16,21 ms; uyandırmalı p50 0,30 ms / p99 0,43 ms / maks 0,59 ms. Yani yoklama Windows'ta zamanlayıcı çözünürlüğüne takılıyor ve frame başına ortalama ~8 ms gecikme + ~16 ms jitter ekliyor. Karar: istisna kabul edildi ve CLAUDE.md'ye yazıldı; pipeline (T005) uyandırma yolunu kullanır, 2 ms yoklama yalnız yedek olarak kalır. Sınır: frame/periyot başına en çok bir bloklamayan çağrı. TX/RX de MMCSS'e kaydedilir (DSP/AI deadline'ı en çok orada kaçar); oyun etkisi T013'te ölçülür. Süreç önceliği normal kalır.

## 3. Tel protokolü
- **Sürümleme:** davet sürümü + ALPN `sefavoice/1` + `Hello` sürümü/yetenekleri. Ana sürüm eşleşmezse bağlantı reddedilir; aşağı pazarlık yok.
- **Ses datagramı:** 8 B başlık (sürüm/tip, bayraklar [DTX/susturma, NS-uygulandı, FEC], 16-bit sıra no, 32-bit 48 kHz zaman damgası) + Opus yükü (≤1275 B). Sıra/zaman damgası aralık denetimi (kötü niyetli eş jitter buffer'a bellek ayırtamaz). **`Bağlı` durumundan önce gelen datagramlar atılır.**
- **Alıcı raporu:** saniyede 1 datagram.
- **Kontrol stream'i:** uzunluk önekli, ≤1 KiB/mesaj, uzunluk bellek ayırmadan önce denetlenir, mesaj hızı sınırlı; aşım bağlantıyı kapatır. Mesajlar: `Hello`, `Auth`, Auth yanıtı, mute/deafen, NS bayrağı, adres adayı güncellemesi, bitrate ipucu, `KeepLeg`, `SasConfirmed` (0x0A; yalnız geçici bağlı durumda, bağlantı başına bir kez), `Bye`. Bilinmeyen tip bağlantıyı kapatır; v1 sonrası tipler yalnız eş ilgili `Capabilities` bitini bildirdiyse gönderilir. Adres adayları ayrıştırıcıda süzülür (port 0, unspecified, multicast, broadcast, IPv4-mapped ret); loopback'i politika katmanı (T006/T010) süzer.
- **Trafik bütçesi (hesaplanmış tahmin; 8 B CID varsayımı doğrulanmadı):** 20 ms'de IPv4 ≈ 89.6 kbps, IPv6 ≈ 97.6 kbps (64 kbps profilde); ters yönde ACK ≈ +10–12 kbps en kötü durum.

## 4. El sıkışma, yetkilendirme, eşleşme
**TLS doğrulayıcı sözleşmesi (iki yön):**
- Sertifikadan SPKI ayrıştırılır, beklenen anahtarla sabit-zamanlı karşılaştırılır; ad ve geçerlilik tarihleri yok sayılır.
- `verify_tls13_signature` **mutlaka** rustls sağlayıcısına devredilir (sahiplik kanıtı); desteklenen şema yalnızca `ED25519`; `verify_tls12_signature` her zaman hata döndürür.
- Eşin anahtarı **yalnızca TLS oturumundan** alınır, asla `Auth` mesajından.
- **Sabitlenmiş-kip (etkin davet yokken):** hem istemci hem sunucu rolündeki doğrulayıcı sabitlenmemiş anahtarı TLS düzeyinde reddeder — üçüncü kişi uygulama katmanına hiç ulaşamaz. **Davet kipinde** bilinmeyen anahtar TLS'i tamamlayabilir ama yalnızca `Auth` gönderebilir.
- RFC 7250 ham açık anahtar (X.509 ayrıştırmasını kaldırır) quinn desteği doğrulanırsa tercih edilir; S2'de bakılır.

**Auth (standart HMAC + TLS exporter kanal bağlama; özel kripto değil):**
- `K = exporter(label="EXPORTER-SefaVoice-pair-v1", context=oturum_kimliği, 32 B)`
- `Auth = HMAC-SHA256(davet_sırrı, protokol_sürümü ‖ "host" ‖ host_pk ‖ "joiner" ‖ joiner_pk ‖ oturum_kimliği ‖ K)` — tüm alanlar sabit uzunlukta; `ring::hmac::verify` ile sabit-zamanlı doğrulama.
- **Tek ve iki yönlü davet akışlarının ikisinde de Auth'u davet rolündeki katılımcı gönderir** (bağlantıyı kim başlatmış olursa olsun). **Eşleşmiş yeniden bağlantıda Auth yoktur:** davet sırrı kalmamıştır; yetki, iki yönde TLS düzeyindeki sabitlenmiş anahtar eşleşmesidir (§3.5'te `Doğrulanıyor → Bağlı`). **Davet tüketimi ve çapraz bağlantı:** ilk başarılı Auth daveti **o katılımcı anahtarına bağlar**; delme penceresi içinde *aynı anahtardan* gelen ikinci Auth (çapraz bağlantının diğer bacağı) kabul edilir, başka her anahtar için davet yanmıştır. Ses ve eşleşme akışı, çapraz bağlantı tekilleştirmesi bittikten sonra başlar. Bağlantı başına tek deneme; hata bağlantıyı kapatır ve sayılır; hatalı denemeler daveti yakmaz ([SECURITY §4](SECURITY.md), T004 kararı). Host→katılımcı doğrulaması, sabitlenmiş host anahtarı üzerindeki TLS imzasıyla zaten sağlanır.
- Bayt düzeyinde tarif ve test vektörleri T004 görev dosyasına girer.

**Eşleşme (denetim bulgusu S-01):**
1. Auth başarılı → eş **geçici** sayılır; ses akar, ama **kalıcı sabitleme ve otomatik yeniden bağlanma yok.**
2. İki tarafta SAS gösterilir: ayrı exporter etiketinden (`"EXPORTER-SefaVoice-sas-v1"`) türetilmiş, 2048 kelimelik listeden **≥4 kelime**.
3. **İki kullanıcı da "Kelimeler aynı / bu benim kardeşim" onayını verince** anahtar sabitlenir. Onaylanmadan kapanan oturum iz bırakmaz.
4. Katılımcı tarafında "davet zaten kullanılmış" hatası açıkça gösterilir (davet hırsızlığı bant dışı fark edilir). Sabitlenmiş eşin parmak izi ayarlarda sürekli görünür.

Dürüst sınır: daveti ilk okuyan saldırgan SAS'ı *eşleşen* kelimelerle geçebilir (MITM değil, taklit); onu ele veren kardeşin sesini tanımamak ve gerçek kardeşin "davet kullanılmış" hatası almasıdır. Bu yüzden onay adımı zorunlu, davet ömrü kısa.

**Kimliği doğrulanmamış yüzey sınırları:** bekleyen el sıkışma ≤4 + kaynak IP başına sınır; `Incoming` üzerinde token bucket; doğrulanmamış adrese Retry; eş başına `max_concurrent_bidi_streams = 1`, uni = 0, küçük alım pencereleri, küçük `datagram_receive_buffer_size`; 5 s içinde Auth gelmezse kapat. Görüşme sırasında üçüncü kişi TLS düzeyinde reddedilir, etkin eşi **asla** yerinden edemez; sabitlenmiş anahtarla yeniden bağlantı eski oturumu ancak eski yol ölü ilan edilince değiştirir.

## 5. Oturum durum makinesi
```mermaid
stateDiagram-v2
  [*] --> Boşta
  Boşta --> Dinliyor: oda oluştur (davet etkin)
  Boşta --> Bağlanıyor: davet yapıştır / eşleşmiş kişiyi ara
  Dinliyor --> Doğrulanıyor: gelen bağlantı
  Bağlanıyor --> Doğrulanıyor: QUIC kuruldu
  Doğrulanıyor --> BağlıGeçici: Auth tamam (ilk kez)
  Doğrulanıyor --> Bağlı: sabitlenmiş anahtar eşleşti
  BağlıGeçici --> Bağlı: iki taraf SAS onayı
  BağlıGeçici --> Boşta: onaysız kapanış (iz yok)
  Doğrulanıyor --> Boşta: red / zaman aşımı
  Bağlı --> YenidenBağlanıyor: yol öldü / uyku / ağ değişti
  YenidenBağlanıyor --> Bağlı: göç ya da eşzamanlı arama başarılı
  YenidenBağlanıyor --> YeniDavetGerekli: süre doldu
  YeniDavetGerekli --> Boşta
  Bağlı --> Boşta: Bye
```
Ses cihazı kaybı ağdan bağımsız alt durumdur (`CihazYok` → varsayılana düş → yeniden aç); görüşme düşmez.

## 6. Kontrol semantiği
| Eylem | Davranış |
|---|---|
| Mute | Capture ve DSP sürer (gösterge için), **ses gönderilmez**; karşıya durum mesajı + başlıkta susturma bayrağı (jitter buffer boşluğu kayıp saymaz, PLC çalıştırmaz) |
| Deafen | Yerelde oynatma kapanır ve mute uygulanır; karşıya durum bildirilir, karşı taraf göndermeyi **durdurabilir** (bant tasarrufu) |
| PTT | Basınca ~20 ms ön-kayıt (halkadan), bırakınca ~150–200 ms kuyruk; değerler ayarlanabilir, T011'de test |
| VAD / DTX | Varsayılan sürekli gönderim; DTX isteğe bağlı (A/B) |
| NS/AI durumu | Susturma boyunca model durumu korunur, uzun sessizlikte sıfırlanır |

## 7. Uyarlama ve gecikme
Girdiler: `PathStats` (rtt − min_rtt, kayıp farkı) + alıcı raporu + gerçek bayt/s. Tepki: Kalite ↔ Dayanıklı profil geçişi ve 64 → 48 → 32 → 24 kbps kademeleri, yavaş yükseliş, histerezis. GCC/transport-cc yok. DSCP: `IP_TOS` modern Windows'ta yok sayılır, qWAVE yönetici ister → varsayılan kapalı. Eski ses asla yeniden gönderilmez.

**Gecikme bütçesi — TAHMİN, satır satır (ölçüm T007/T014'te):**
| Kalem | Tahmin |
|---|---|
| Capture (WASAPI shared, periyot + motor tamponu) | 10–20 ms |
| 10 ms blokları 20 ms frame'e biriktirme | 0–10 ms |
| Resampler(lar) grup gecikmesi | 1–5 ms |
| NS: Hafif ≈ 0–10 ms · DFN3 = 40 ms | 0–40 ms |
| Opus lookahead (VOIP) | ~6.5 ms |
| Frame süresi | 20 ms |
| Ağ tek yön | X |
| Jitter buffer | 20–40 ms |
| RX→render halkası + render (periyot + motor) | 15–30 ms |
| **Toplam (`Hafif`, NS 0–10 ms alınarak)** | **≈ 73–142 ms + X** |

**Kullanıcıya açık not:** istenen aralığın 40 ms alt ucu bu varsayılan tasarımla **ulaşılamaz**; gerçekçi beklenti iyi ağda ~80–140 ms + ağ gecikmesidir. Kabul hedefi buna göre konmuştur (§5). 40–60 ms ancak 10 ms frame + IAudioClient3 düşük periyot + LAN'da neredeyse sıfır jitter buffer ile ve daha yüksek bant genişliği/CPU pahasına denenebilir (T009 sonrası isteğe bağlı "Düşük gecikme" profili).

## 8. Hata kurtarma özeti
| Olay | Davranış |
|---|---|
| Ses cihazı çıkarıldı / varsayılan değişti | `CihazYok` alt durumu; varsayılan cihaza düş, akışı yeniden aç; görüşme düşmez |
| Cihaz biçimi değişti (ör. Bluetooth HFP) | Akış yeni biçimle yeniden açılır; kullanıcı uyarılır |
| Uyku / uyanma | Platform olayı → oturum `YenidenBağlanıyor`; ses akışları yeniden açılır |
| Ağ arayüzü değişti (Wi-Fi ↔ Ethernet) | Aday listesi yenilenir, karşıya bildirilir; yol öldüyse eşzamanlı arama |
| Yol öldü | 60 s boyunca eşzamanlı arama; olmazsa `YeniDavetGerekli` |
| NS/AI deadline aşımı | Histerezisle `Hafif` kipe düş, UI'da bildir |
| Model dosyası özeti uyuşmuyor | Model yüklenmez, `Hafif` kip |
| Pipeline thread'i panikledi | Pipeline yeniden başlatılır; süreç düşmez ([ADR-010](adr/ADR-010-log-ve-hata.md)) |
| Güvenlik duvarı engelliyor | Tanı mesajı; uygulama kural **eklemez** |
