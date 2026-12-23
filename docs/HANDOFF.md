# SefaVoice — handoff (yeni oturumun giriş noktası)

Son güncelleme: 2026-12-21

## Şu an neredeyiz
- **Uygulama yazıldı ve `main` dalında.** Windows x64 ana hedef; imzasız macOS Apple Silicon deneme sürümü var. Görev durumları: [STATUS.md](STATUS.md). İnceleme kayıtları: [REVIEW.md](REVIEW.md).
- **Gerçek cihaz kanıtı sınırlı:** aşağıdaki "Güncel devir" bölümlerindeki PC-A yerel döngü koşuları ve iki ev arasındaki tek Mac↔Windows görüşmesi. Elle test listelerinin çoğu koşulmadı.
- **Faz 1 (2026-12-21):** yeni özellik yok; belge düzeltme, küçük temizlik, T022 ve gerçek cihaz test planı. Faz 2'ye kullanıcı onayı olmadan geçilmez.
- **Bu dosyanın yapısı:** aşağıdaki "Kesinleşmiş kararlar" tablosu ve "Güncel devir" bölümleri tarih sırasıyla birikmiş **geçmiş kayıtlardır** (ölçüm kayıtları dahil, korunur). Çelişki olursa sırasıyla STATUS.md, sonra en yeni tarihli bölüm geçerlidir. Planlama dönemine ait "Sıradaki görev" ve "Opus geliştirici oturumu için başlatma talimatı" bölümleri tarihseldir, artık uygulanmaz.

## Okuma sırası
1. [../CLAUDE.md](../CLAUDE.md) — kurallar ve yetki sınırları
2. Bu dosya
3. [STATUS.md](STATUS.md) — görev durumları
4. Görevine ait dosya: [tasks/](tasks/) ve orada listelenen ADR'ler: [adr/](adr/)
5. Gerektiğinde: [PLAN.md](PLAN.md), [ARCHITECTURE.md](ARCHITECTURE.md), [SECURITY.md](SECURITY.md), [TEST_PLAN.md](TEST_PLAN.md), [PERFORMANCE.md](PERFORMANCE.md)

## Kesinleşmiş kararlar (özet)
| Konu | Karar | ADR |
|---|---|---|
| Transport | QUIC datagram: quinn 0.11 + rustls + ring; TLS 1.3, ALPN `sefavoice/1`, 0-RTT ve biletler kapalı | [001](adr/ADR-001-transport.md) |
| Bağlantı | LAN (manuel/kod içindeki ev içi adresler; **mDNS uygulanmadı**), doğrudan host, eşzamanlı arama ile hole punch, isteğe bağlı STUN; IPv4 + **isteğe bağlı IPv6** (T024; ikinci, yalnız-IPv6 soket; varsayılan kapalı; gerçek IPv6 ağında denenmedi); UPnP ve relay yok; çift CGNAT garanti değil | [002](adr/ADR-002-baglanti-ve-davet.md) |
| Ses G/Ç | `wasapi` crate, event-driven shared mode; fallback cpal | [003](adr/ADR-003-windows-ses.md) |
| Codec | libopus 1.6 (`opus` + `opusic-sys`), 48 kHz mono 20 ms; Kalite / Dayanıklı profilleri | [004](adr/ADR-004-codec.md) |
| DSP/AI | `sonora` klasik zincir; AI modeli T008 bake-off'unda; varsayılan `Hafif`; `Güçlü` klasik kip eklendi; **AI modeli üründe yok** (`sv-ai` boş iskelet, `tract` workspace'ten çıkarıldı) | [005](adr/ADR-005-dsp-ve-ai.md) |
| Jitter/saat | RX render talebiyle sürülür; tek resampler; kendi jitter buffer'ımız | [006](adr/ADR-006-jitter-ve-saat.md) |
| GUI/girdi | eframe (Windows'ta varsayılan glow, `SEFAVOICE_RENDERER=wgpu` seçilebilir); Windows'ta Raw Input, macOS'ta olay dinleyicisi ile PTT; tray (yalnız Windows) | [007](adr/ADR-007-gui-ve-girdi.md) |
| Güvenlik | Ed25519 kimlik, sabitleme, tek kullanımlık davet, zorunlu SAS onayı, DPAPI (Windows) / Keychain (macOS) | [008](adr/ADR-008-guvenlik-ve-kimlik.md) |
| Paketleme | Taşınabilir klasör, statik CRT, imzasız, DLL arama sertleştirmesi | [009](adr/ADR-009-paketleme.md) |
| Log/hata | `tracing`, hiçbir düzeyde sır yok, pipeline panikte yeniden başlar | [010](adr/ADR-010-log-ve-hata.md) |

## Sıradaki görev
**T000 — risk spike'ları** ([tasks/T000-risk-spikes.md](tasks/T000-risk-spikes.md)). Arayüzler dondurulmadan önce altı bilinmeyeni ölçer. Sonra T001; ardından T002 ∥ T003 ∥ T004.

Bağımlılık zinciri: `T000 → T001 → (T002 ∥ T003 ∥ T004) → T005 → T006 → T007 [M1] → (T008 ∥ T009 ∥ T010 ∥ T011) → T012 → T013 → T014`

## Test kapıları
Komutlar [../CLAUDE.md](../CLAUDE.md) "Test kapıları"nda; ölçülebilir eşikler [TEST_PLAN.md](TEST_PLAN.md) ve [PERFORMANCE.md](PERFORMANCE.md)'de. M1 kapısı (T007) tanımı [PLAN §4](PLAN.md)'te.

## Açık riskler (en önemlileri)
1. İki evin ağ türü bilinmiyor; çift CGNAT + IPv6 yoksa doğrudan internet bağlantısı olmayabilir.
2. QUIC tıkanıklık denetimi sabit hızlı sesi tutabilir (S2 ölçer).
3. Hole punching kodu bize ait; S1 başarısız olursa kapsam daralır.
4. `sonora` genç bir crate; DeepFilterNet bakımsız ve 40 ms gecikmeli.
5. Windows 11 Smart App Control imzasız EXE'yi engelleyebilir.
6. N7 düzeltmesi bağımsızca doğrulanmadı ([REVIEW.md](REVIEW.md)).
Tam liste ve `DOĞRULANMADI` kalemleri: [PLAN §7](PLAN.md).

## Ortam notları
- Hedef: Windows 10/11 x64. Derleme için Rust stable, MSVC Build Tools, cmake gerekir (henüz kurulu olduğu doğrulanmadı).
- Klasör henüz git deposu değil; `git init` kullanıcı iznine bağlı. Worktree ile paralel çalışma git deposu gerektirir.
- Proje ajanları: `.claude/agents/sv-implementer.md`, `sv-reviewer.md`, `sv-researcher.md`.

---

## Opus geliştirici oturumu için başlatma talimatı (kopyala-yapıştır)

> Yalnızca kullanıcı kodlamayı açıkça onayladıktan sonra kullanılır. `Txxx` yerine görev kimliğini yaz.

```
SefaVoice projesinde Implementation Engineer rolündesin. Görevin: Txxx.

Önce sırasıyla oku: CLAUDE.md, docs/HANDOFF.md, docs/tasks/Txxx-*.md ve o dosyada
listelenen ADR'ler. Kararları yeniden araştırma; görev dosyasında "DOĞRULANMADI"
işaretli noktaları ölçerek netleştir ve raporla.

Kurallar:
- Yalnızca görev dosyasındaki "Yetkili dosyalar" içinde değişiklik yap. Başka bir
  dosya gerekiyorsa dur ve nedenini bildir.
- CLAUDE.md'deki gerçek zamanlı ses ve güvenlik kurallarına uy.
- Testleri yaz ve çalıştır. Çalıştırmadığın testi "geçti" diye yazma.
- Commit ve push yapma; sistem/ağ ayarı değiştirme.

Bitince görev dosyasındaki "Rapor formatı"na göre raporla: değişen dosyalar,
çalıştırdığın komutlar ve gerçek çıktıları, ölçümler (donanım ve yöntemle),
kabul kriterlerinin tek tek durumu, kalan riskler. Durumu IMPLEMENTED olarak
bildir; ACCEPTED kararını bağımsız inceleme sonrası Fable verir.
```

---

## Güncel devir — 2026-12-06, bulut oturumu (bu bölüm üsttekilerle çelişirse bu geçerlidir)

**Nerede kaldık:** T000 ACCEPTED (kısmi). **T001 ACCEPTED** (`main-rqaht3` `7d9d5ed`, CI 47718798761; kayıt [REVIEW](REVIEW.md) "T001"). `sv-core` sözleşmeleri **donduruldu**: bundan sonraki her değişiklik entegratör sırasından geçen "sözleşme değişikliği isteği"dir. Önceden onaylı istekler: `ByeReason::SasRejected` (T006), yanıt kodu biçimi (T010).

**Güncelleme 2026-12-07:** T002 ACCEPTED (kısmi; gerçek cihaz testleri kullanıcıda), **T004 ACCEPTED (kısmi)** (`323d998`, CI 47741849440). **T003:** kod worktree `.claude/worktrees/agent-ae8da403a122f0bf2` içinde staged, commit YOK — izin sistemi ajanın commit'ini reddetti; entegratörün onun yerine commit etmesi **kullanıcı onayı bekliyor** (onaysız yapılmaz). Bulut konteyneri geri alınırsa bu worktree kaybolur ve T003 yeniden yazılır.

**Kullanıcı kararları 2026-12-07:** (1) T003'ün staged çalışmasını entegratörün commit etmesi **onaylandı** (`7eb31cd`, ana dalda `c5a5293`); (2) TX uyandırma istisnası **onaylandı** — `CLAUDE.md` gerçek zamanlı kurallarına yazıldı, pipeline `tx_wake_signal` çağırır. (3) SAC: kullanıcı önce ayarla çözmeyi, olmazsa kapatmayı düşünüyor; "kapatınca geri açmak için sıfırlama" konusu araştırılıyor (sonuç ADR-009 ekine yazılacak).

**T003 ACCEPTED (kısmi)** (`43dc351`, CI 47796922055, 3 inceleme turu). **Sıradaki iş: T005** (pipeline + yerel QUIC loopback). T005'e taşınanlar: susma sözleşmesi (sıra artmaz, zaman damgası ilerler; son SILENCE 2–3 kez) — T003-D4; gerçek `rubato` ile kayma testi; T004-D11/D12; debug'da `assert_no_alloc::AllocDisabler` küresel ayırıcı; üçüncü taraf log hedefleri en çok DEBUG (T004-O8); TX uyandırma yolu (onaylı istisna); jitter belge/test yorumu düzeltmesi (T003-D1). SAC araştırması: [RESEARCH](RESEARCH.md) "Smart App Control".

**T005 ACCEPTED (kısmi)** (`1873391`, CI 47841355217, 3 inceleme turu; 3. tur KRİTİK/YÜKSEK/ORTA 0). Gerçek cihaz kriterleri ÇALIŞTIRILMADI (T005-GC; adımlar [T005 "Elle test"](tasks/T005-pipeline-ve-yerel-gorusme.md)). **Sıradaki iş: T006** (oturum durum makinesi, eşleşme/SAS, asgari UI). T006'ya taşınanlar görev dosyasının "Devir ekleri"nde: susturma açılışında QPC kesimi (T005-D1, gizlilik), `attach`/PTT başlangıç durumu (D2), onay göstergesi (D4), önceden onaylı sözleşme/belge değişiklikleri, hata metni ve `Busy` beklemesi. T008/T009/T011 görev dosyalarına da devir ekleri yazıldı. Varsayılan mikrofon kipi **açık mikrofon**; bas-konuş isteğe bağlı (T011). T007 (ilk iki-PC görüşmesi) kullanıcı + kardeş ister ve T002-GC/T005-GC/T004-PC elle testlerine bağlıdır.

**T006 ACCEPTED (kısmi)** (`411be85`, CI 47877745272, 3 inceleme turu). `sefavoice.exe` Windows CI'da derleniyor (17,9 MB, VC/UCRT'siz). İki-PC kriterleri ÇALIŞTIRILMADI (T006-GC; adımlar [T006 "Elle test"](tasks/T006-oturum-ve-lan-gorusmesi.md)). **Sıradaki iş: T007 (M1)** — kullanıcı + kardeşi, SAC kararı ve [PLAN §7.2](PLAN.md) ağ kontrolü gerekir; **durma noktası**. T008–T011 plan gereği T007'yi bekler. Açık kullanıcı kararı: **T006-O3** (kardeşin son adresi DPAPI kaydında saklansın mı; öneri evet). T007/T010/T011/T012/T013 görev dosyalarına devir ekleri yazıldı. Derlenmiş programlar her yeşil CI koşusunda `sefavoice-windows-x64` artifact'ı olarak yüklenir (30 gün saklanır; ilk koşu 47880103110, `9a94f14`); kullanıcı GitHub → Actions → koşu → Artifacts'tan indirir (GitHub oturumu gerekir).

**SAC (kullanıcı kararı ve gözlemi, 2026-12-07, PC-A):** kullanıcı Akıllı Uygulama Denetimi'ni **kapattı**. Kullanıcının ekran görüntüsü: "Kapalı" seçili, "Açık" seçeneği hâlâ seçilebilir (gri değil), "Değerlendirme" gri; kullanıcı kapatıp yeniden açabildiğini bildirdi. Windows sürümü/yapı numarası kaydedilmedi. `sefavoice.exe`'nin bu PC'de çalıştığı henüz DOĞRULANMADI (kullanıcı deneyecek). İmzalama: kendi imzamız SAC'de geçmez; ücretli imza kararı T013'e ertelendi (kullanıcıya bildirildi).

**İlk gerçek cihaz koşusu (kullanıcı, PC-A, 2026-12-07; elle, tek koşu):** `call.exe --local --secs 60` (CI artifact'ı, `9a94f14`). Sonuç `CLEAN`: deadline_miss 0, capture_overrun 0, render_underrun 0, concealed 0, late 0, rebuffer 0, restarts 0; MMCSS TX/RX Registered; TX p99 ≤256 µs (en çok 287 µs), RX p99 ≤128 µs; jitter hedefi 40 ms, derinlik 40–60 ms; opus 55,6 kbps, tahmini IPv4 81,2 kbps; kayma 12 / 129 ppm. Cihaz biçimi: yakalama ve çalma 48 kHz, 2 kanal, F32, periyot 10 ms, `category=Other raw=false`. **Eksik ortam bilgisi (kaydedilmedi):** işlemci, Windows yapı numarası, mikrofon/kulaklık türü. **Kullanıcının kulak izlenimi:** kendi sesini duydu, gecikme iyi, ama **cızırtı** var (rahatsız etmeyecek düzeyde) — sayaçlar kesinti göstermiyor. Kullanıcı sonradan netleştirdi: duyduğu şey fan sesi / oda uğultusu / mikrofon hışırtısı, yani **işlenmemiş ortam gürültüsü** (çıtırtı ya da kesilme değil); beklenen davranış, T008 (gürültü bastırma) ile ele alınır. Yan bulgu: `SetDuckingPreference failed direction=Capture hr=0x88890003` uyarısı (yakalama ucunda ducking tercihi desteklenmiyor) → T011'de ele alınır. T005-GC'nin 60 s kısmı koşuldu; 30 dk ve gecikme ölçümü hâlâ ÇALIŞTIRILMADI.

**T007 hazırlık (2026-12-07):** kullanıcı PC-A'da `sefavoice.exe`'nin açıldığını, oda oluşturabildiğini ve davet kodunun üretildiğini bildirdi (elle, tek gözlem). İki kardeş **ayrı evlerde/ağlarda**; kullanıcının gördüğü adres 192.168… (iç adres) — §7.2 kontrolü (modem WAN IP'si ↔ dış IP karşılaştırması) iki ev için hâlâ YAPILMADI. **Bulunan eksik (T007 engelleyici):** davet yalnız LAN adresini taşıyor (`CandidateSource::Auto`); internet görüşmesi için host'un dış adresini davete koymanın yolu UI'da yok. Çözüm: UI'da isteğe bağlı "internet adresi" alanı → davete ek aday (STUN/dış istek yok; kullanıcı elle girer). 30 dk koşusunu kullanıcı yapacak.

**Kullanıcı kararı 2026-12-07 (T006-O3):** kardeşin son bilinen adresi bilgisayarda **şifreli (DPAPI kaydında) saklansın** — onaylandı. Uygulama: `sv-secrets` kayıt v2 (v1 kayıtlar okunur), "eşi unut" adresi de siler, adres hiçbir log düzeyinde yazılmaz; sözleşme değişikliği entegratör sırasıyla, dış adres alanı işinden sonra aynı geliştiriciyle seri.

**Bağlantı yönü (2026-12-07):** kullanıcı "tak çalıştır, başkaları da kullanabilmeli" hedefini vurguladı; STUN kararını mimara bıraktı. Karar: STUN varsayılan kapalı, tek açık kullanıcı onayıyla açılır, önerilen sunucu `stun.cloudflare.com:3478`, değiştirilebilir (ayrıntı [T010 devir ekleri](tasks/T010-nat-ve-yeniden-baglanma.md)). T007'den sonra T010 önceliklidir. Relay (aktarma sunucusu) kararı yok; çift CGNAT'ta doğrudan bağlantı garanti değil — ölçülünce kullanıcıya getirilecek (maliyet = durma noktası).

**30 dk gerçek cihaz koşusu (kullanıcı, PC-A, 2026-12-07; elle, tek koşu):** `call.exe --local --secs 1800 --expect-clean` → `CLEAN`. 90 002 frame; deadline_miss 0, capture_overrun 0, capture_discontinuities 0, render_underruns 0, concealed 0, late 0, overflow 0, rebuffers 0, queue_full 0, stale 0, restarts 0; MMCSS TX/RX Registered. TX p50 ≤128 µs, p99 ≤256 µs, en çok 420 µs; RX p99 ≤128 µs, en çok 398 µs. Jitter hedefi/derinlik 40 ms; kayma 12 / −9 ppm; opus 62,6 kbps, tahmini IPv4 88,2 kbps; liveness_timeouts 2 / 1 (30 dk'da; etkisi görülmedi — sayaçlar temiz; nedeni incelenmedi). Ortam bilgisi (işlemci, Windows yapısı, ses cihazı türü) hâlâ kaydedilmedi; oyun yükü yoktu. **T005 "30 dk'da underrun/overrun 0" kriteri bu koşuda KARŞILANDI** (yerel loopback, tek PC). Ağızdan-kulağa gecikme ölçümü hâlâ ÇALIŞTIRILMADI.

**§7.2 ağ kontrolü — PC-A evi (kullanıcı bildirimi, 2026-12-07):** modemin WAN IPv4 adresi ile dış IP aynı → **kamu IPv4, CGNAT değil**; bağlantı PPPoE (DSL), arayüzde IPv4+IPv6 etkin görünüyor (IPv6'nın gerçekten çalıştığı DOĞRULANMADI). Adres dinamik olabilir (sabit IP yok). Adresin kendisi bilerek kaydedilmedi. Sonuç: bu ev M1'de host olabilir (kullanıcının modemde yapacağı UDP port yönlendirmesiyle). **Kardeşin evi: henüz kontrol edilmedi.**

**DURAKLATMA (kullanıcı kararı 2026-12-07):** "T007 hazırlık aşamasında duralım şimdilik." Yeni iş başlatılmaz; kullanıcı devam demeden düzeltme turu, T010 ya da başka görev açılmaz. Duraklama anındaki durum: T007 hazırlık kodu ana dalda (davete elle dış adres `469a136`/`4b18a33`; T006-O3 adres saklama `1b320fb`/`f234387`/`f4217d6`; fuzz hedefi düzeltmesi `1e96479`; tek seferlik `probe-stun.yml`), Windows CI `c5cfbb1` için yeşil; **bağımsız inceleme kullanıcı isteğiyle yarıda durduruldu, sonuç YOK** (devam edilirken yeni bir `sv-reviewer` ile baştan yapılır; aralık `73a5089..d82d17c`). Fuzz düzeltmesini içeren `d82d17c` için Windows CI koşusu (47918302722) kullanıcı isteğiyle **iptal edildi** — bu commit için Windows kanıtı yok. Açık kullanıcı seçimi: ilk iki-ev denemesi kapı yönlendirmesiyle şimdi mi, delik açma (T010) yazıldıktan sonra mı. Kardeşin evinin ağ kontrolü yapılmadı. Devam ederken: önce inceleme bulgularının triage'ı.

**DEVAM (kullanıcı 2026-12-12: "kaldığın yerden devam et"):** duraklatma kalktı. T007 hazırlık incelemesi yeni bir `sv-reviewer` ile baştan başlatıldı (aralık `73a5089..d82d17c`); iptal edilen CI koşusu 47918302722 yeniden başlatıldı. Açık kullanıcı seçimi sürüyor: ilk iki-ev denemesi kapı yönlendirmesiyle mi, delik açma (T010) sonrası mı; kardeşin evinin ağ kontrolü yapılmadı.

**Kullanıcı kararı 2026-12-12 (sıra değişikliği):** "modeme dokunmayalım, delik açmayı bekleyelim." → **T010, T007'den (M1) önce yapılır**; M1'in internet ayağı kapı yönlendirmesi olmadan, T010'un delik açma + (onaylı) STUN yoluyla koşulur. Plan sapması (PLAN: T008–T011, T007'yi bekler): T010 için "T007 kabul edilmiş" önkoşulu kaldırıldı; T008/T009/T011 hâlâ M1'i bekler (taban ölçümleri gerekir). Risk: ilk gerçek görüşmede sorun çıkarsa ses mi bağlantı yöntemi mi ayrımı zorlaşır → T010 testlerinde gecikme/kayıp vekilli gerçek QUIC senaryoları zorunlu; M1'de önce aynı-LAN denemesi (T006-GC), sonra internet. Kardeşin evinin ağ türü bilinmiyor (kullanıcı soracak); CGNAT çıkarsa delik açma tutmayabilir — o durumda seçenekler (operatörden CGNAT dışına alma, overlay, relay) kullanıcıya getirilir. Sıra: T007 hazırlık incelemesi biter → T010 başlar (aynı dosyalar, seri).

**T007 hazırlık incelemesi bitti (2026-12-12):** ayrı `sv-reviewer`, aralık `73a5089..d82d17c` → elle dış adres KABUL, adres saklama KABUL ([REVIEW](REVIEW.md) "T007 hazırlık"). Windows CI 47918302722: build yeşil, **supply-chain kırmızı** (serde 1.0.229 ve iki yan paketi sonradan yanked). Bakım turu açıldı (T007H-B; ayrı worktree'de `sv-implementer`): `Cargo.lock`'ta yalnız serde üçlüsü, fuzz README/tohum üreticisi, iki test boşluğu, `…_unchecked` işlevinin ürün derlemesinden çıkarılması. Sonraki adımlar: birleştir → push → Windows CI tam yeşil → dar inceleme → **T010 başlar**. Yeşil koşu çıkana dek kullanıcıya yeni paket önerilmez. Not: yeni sürümün yükselttiği kaydı eski paket açamaz (veri kaybolmaz; [SECURITY §5](SECURITY.md)).

**Bakım turu kapandı (2026-12-12):** `d1e124c` birleştirildi; dar inceleme KABUL; Windows CI 48968632611 build + supply-chain yeşil, `sefavoice-windows-x64` paketi üretildi. **T010 başladı** (ayrı worktree'de `sv-implementer`; kapsam kararı görev dosyasında: UPnP ertelendi, STUN onayı kalıcı değil, yeni bağımlılık yok). T010 geliştiricisine iletilecek küçük iş: T007H-B-D1.

**T010 IMPLEMENTED → REVIEW (2026-12-12):** geliştirici commit atmadı (kendi kuralı); entegratör çalışma ağacını tek commit (`a49b497`) olarak kaydedip `60a6e8f` ile birleştirdi. Geliştirici beyanı (Linux kabı; doğrulanması incelemecide): kademe 1–4 tam, kademe 5 kısmi (kanonik adres var, çift yığın soket yok — `socket2` bağımlılığı ister, entegratör kararı), relay yalnız tasarım notu; 509 test yüksüz/yük altında geçti; fuzz 2 hedef ≈121 s çökme yok; `Cargo.lock` değişmedi. Bilinen sınır (benzetim): simetrik NAT ↔ simetrik/port-kısıtlı NAT'ta delik açılmıyor. Dikkat edilecek davranış değişiklikleri: `dial_grace` varsayılanı 0; düşürülen bağlantı `Busy` ile kapanıyor. Açık karar: davet beklerken NAT canlı tutma ("sürekli yoklama yok" ile gerilim). Windows kanıtı: `60a6e8f` koşusu bekleniyor.

**T010 1. inceleme (2026-12-12): FIX_REQUIRED**, KRİTİK/YÜKSEK yok ([REVIEW](REVIEW.md) "T010"). Windows CI 48973393560 (`60a6e8f`) tam yeşil. 1. düzeltme turu aynı geliştiriciyle sürüyor (karışık sürüm/`KeepLeg` yeteneği; T007H-O3/D1/D4; STUN sonucu süzme; test boşlukları; küçükler). Entegratör belgeleri yazdı: ADR-002 Ek B (çift CGNAT yolu + relay tasarım notu), SECURITY §6 notu. Düzeltme gelince: kaydet/birleştir → push → Windows CI → 2. inceleme (ayrı incelemeci). Elle kriterler T010-GC olarak kalacak (ağ matrisi, paket yakalama).

**T010 1. düzeltme turu geldi (2026-12-12):** `48f3f8c`, birleştirme `cc4d58d` (geliştirici yine commit atmadı; entegratör kaydetti). Beyan (Linux; doğrulama 2. incelemecide): 9 maddenin hepsi düzeltildi; `KEEP_LEG` yetenek biti + `PROTOCOL_MINOR=1`, eski eşle tek bacak kuralına düşülür; kademeli paralel arama (300 ms); anahtar uyuşmazlığında adres eleme (yalnız bellekte); STUN sonucu yalnız genel + 100.64/10; 523 test yüksüz/yük altında geçti. 2. inceleme (ayrı `sv-reviewer`) ve `cc4d58d` Windows CI koşusu sürüyor. Elle teste eklenecekler: eski pakete karşı karışık sürüm görüşmesi; aynı eşle yeniden eşleşme.

**T010 ACCEPTED (kısmi) (2026-12-12):** 2. inceleme ACCEPT; Windows CI 48978031139 (`cc4d58d`) tam yeşil, paket üretildi. Açıklar: T010-GC (elle, kullanıcı + kardeşi), T010-O-A + T010-D-A/C/D/E/F → bakım turu T010-B (aynı geliştirici, sürüyor; bitince kaydet/birleştir → CI → dar inceleme). **Sıradaki: T007 (M1)** — kullanıcının iki-ev denemesi; adımlar T010 görev dosyası "Elle test". M1'den sonra T008 ∥ T009 ∥ T011. Kardeşin evinin ağ türü hâlâ bilinmiyor.

**T010-B (2026-12-12):** bakım turu `e859c69`/`22d3103`; Windows CI 48986270357 yeşil; dar inceleme FIX_REQUIRED (ORTA 1: eş değişince elenmiş adres listesi temizlenmiyor — gerileme; DÜŞÜK 3). Düzeltme aynı geliştiricide sürüyor; gelince kaydet/birleştir → CI → aynı kapsamda dar inceleme. **Kullanıcıya önerilen paket: `cc4d58d` koşusu (48978031139)** — `22d3103` paketi bu gerilemeyi içerir (yalnız eş kimlik yenileyip yeniden eşleşince görünür).

**T010-B kapandı (2026-12-12):** düzeltme `d866a9d`/`dbb09d6`; dar inceleme KABUL; Windows CI 48989920013 tam yeşil. **Kullanıcıya önerilen paket artık bu koşunun `sefavoice-windows-x64` çıktısı.** Açık kod işi yok; bekleyen: kullanıcı + kardeşinin iki-ev denemesi (T007/M1; T006-GC + T010-GC; adımlar T010 görev dosyası "Elle test"). M1 sonucuna göre: T008 ∥ T009 ∥ T011. Ertelenen küçükler: T010-B-D1, T010-D-IPv6, T010-U.

**Sıra değişikliği (2026-12-12, entegratör kararı):** kullanıcı Windows PC'sinden uzakta (Mac'te) — iki-ev denemesi şimdilik yapılamıyor; "gürültü engelleme oldu mu" diye sordu (yanıt: henüz yok). M1 beklenmeden **T008 kademe A** (klasik gürültü azaltma zinciri, `Ham`/`Hafif`) başlatıldı; AI/AEC/dinleme kademe B'de, M1'den sonra. Risk: ilk gerçek görüşmede ses sorunu çıkarsa zincir de şüpheli olur → `Ham` kipi UI'dan seçilebilir kalır.

**Açık kaynak hazırlığı (kullanıcı isteği 2026-12-12):** `README.md` İngilizce (logo, rozetler, şema: `docs/assets/`), `README.tr.md` Türkçe; ajan tanımları ve `CLAUDE.md` İngilizceye çevrildi (sözlük `CLAUDE.md` "Language"); commit iletileri bundan sonra İngilizce. `docs/` altı Türkçe kaldı — çeviri kademeli, M1'den sonra (çalışan görevleri bozmamak için). **`main`'e birleştirildi:** PR #1, birleştirme `604b47f` (kullanıcı açıkça istedi); çalışma dalı `main-rqaht3` aynı uca ilerletildi. T008 kademe A bu birleştirmede yok.

**T008 kademe A IMPLEMENTED → REVIEW (2026-12-12):** `f32abd7`/`162e881` (geliştirici commit atmadı; entegratör kaydetti). Geliştirici beyanı (Linux bulut kabı, **sentetik** sinyal; doğrulama incelemecide): zincir HPF → NS (sonora; nnnoiseless karşılaştırma) → AGC2 → limiter; kip değişimi kilitsiz; zincir gecikmesi 334 örnek (≈7 ms), `Ham` kipte de aynı (sapma: tık/zaman kayması olmasın diye); duraklamada gürültü azalması sonora ≈4–11 dB, nnnoiseless ≈5–14 dB ama 24 dB'ye varan pompalama → öneri sonora; blok süresi p99 ≈58–70 µs; 564 test geçti; **sv-app derlenmedi** (Windows CI gösterecek). Entegratör onayları (görev içinde): iç bağımlılık kenarları + `Cargo.lock` 4 iç satır; `session.rs`'e dar ekleme (`start_with_chains`). Açık istekler: CI'a `call --ns hafif` adımı; `flush_denormals`'ın ortak crate'e taşınması; `sv-dsp/src/lib.rs` yorumu. Elle (T008-GC): dinleme (Ham/Hafif), kip değişiminde tık, susturma kuyruğu, PC-A'da `call.exe --ns hafif` süreleri.

**T008-A 1. inceleme (2026-12-12): FIX_REQUIRED** ([REVIEW](REVIEW.md) "T008 kademe A"; ADR-005 Ek C). YÜKSEK bulgu yalnız karşılaştırma motorunda (`nnnoiseless`; ürün varsayılanı sonora etkilenmiyor) → ürün derlemesinden çıkarılıyor. Windows CI 49013370960 yeşil (`sv-app` derlendi). 1. düzeltme turu aynı geliştiricide; gelince kaydet/birleştir → CI → 2. inceleme (ayrı incelemeci). `main`'e ancak kabulden sonra birleştirilir (yeni PR).

**T008 kademe A ACCEPTED (kısmi) (2026-12-12):** 2. inceleme ACCEPT; Windows CI 49018963148 (`5fb5fe3`) tam yeşil (yeni `call --ns light` adımı 2/2 CLEAN). Açıklar: T008-GC (dinleme; adımlar görev dosyasında), T008A-D1…6 (kademe B'nin ilk işi; D2 bake-off'tan önce şart), T008A-F10 (T012). **`main`'e henüz birleştirilmedi** (PR #1'den sonra gelen iş; kullanıcıya soruldu). Açık kod işi yok; bekleyen: kullanıcının Windows'a dönmesi (M1 iki-ev denemesi + dinleme). M1 beklenmeden başlatılabilecek adaylar: T011 (bas-konuş/tepsi), T009 (uyarlamalı ağ; taban ölçümü ister → M1 sonrası daha doğru).

**Kararlar (bu oturum):**
- DFN3/tract workspace'ten çıkarıldı, istisna yok; AI bağımlılıkları T008'de "denetimden istisnasız geçer" ölçütüyle yeniden eklenir ([ADR-005 Ek B](adr/ADR-005-dsp-ve-ai.md)).
- Taşma sözleşmesi: `rtrb` kalır; tüketici en eskiyi (doluluk + yaş) atar, dolu kuyrukta üretici yeniyi düşürür ([ARCHITECTURE §2](ARCHITECTURE.md)).
- rustls sağlayıcısı: gerekçeli `#[allow(deprecated)]` + daraltma ([ADR-001 Ek A](adr/ADR-001-transport.md)).
- Rust araç zinciri `1.100.1`'e sabit; yükseltme entegratör kararıdır.

**Depo ve ortam:**
- Herkese açık depo `msbayindir/SefaVoice` (MIT). Geçmiş yeniden yazıldı; 2026-12-07 öncesi belgelerdeki SHA/koşu numaraları özel arşiv deposuna (`msbayindir/SefaVoice-private-archive`) aittir.
- **Bulut oturumu yalnız `main-rqaht3` dalına push edebilir.** CI (`.github/workflows/ci.yml`) `main`, `main-*`, `t0*/**` push'larında koşar; aynı dalda yeni push eski koşuyu iptal eder. Paralel görevler ayrı worktree'lerde yürür, entegratör sırayla bu dala birleştirip push eder; Windows kanıtı o koşudur.
- Bulut (Linux) ortamında SAC yok: `sv-core`, `sv-ai`, `sv-jitter`, `sv-codec`, `sv-dsp`, `sv-dsp-core` yerelde derlenir/test edilir; `cargo check --target x86_64-pc-windows-msvc` C bağımlılığı olmayan crate'lerde (ör. `sv-audio-io`, `sv-platform`, `sv-secrets`) tip denetimi verir; `ring` isteyenler (`sv-net` ve üstü) yalnız Windows CI'da derlenir. **Kabul kapıları `windows-latest` CI'dır.** GitHub'a yalnız `gh api` (REST) ile erişilir.
- PC-A'da Smart App Control yerel Rust ikililerini engeller (ADR-009 Ek A); karar gerçek cihaz testlerine ertelendi.
- Commit kimliği bulut oturumunda `Claude <noreply@anthropic.com>`; kişisel e-posta, gerçek ad, yerel kullanıcı yolu depoya/loglara yazılmaz.

**Kullanıcı kararları (kalıcı):** T000–T014 için toplu kodlama onayı (aşamalar arası sorulmaz); depo herkese açık + MIT; kullanıcıyla sade, teknik olmayan Türkçe konuşulur. Durulacak yerler: SAC, iki-PC/kardeş testleri, modem/firewall/UPnP, yeni dış servis, ücret.

### 2026-12-12 — sıra değişikliği (kullanıcı kararı)
Kullanıcı Windows PC'sine uzun süre erişemeyecek: "uygulamayı tamamlayalım, sonra test eder, ona göre düzenleriz". M1 (T007) kapısı kodlamayı **artık bloke etmiyor**; sıra: T009 ∥ T011 → T008 kademe B → T012 → T013. Her görev kod + CI ile "ACCEPTED (kısmi)" olur; elle kriterler `…-GC` kalemleri olarak birikir ve kullanıcı dönünce topluca koşulur (T014 ile birlikte). `main` = `d432393` (PR #2, CI 49023757823 yeşil).

## Güncel devir — 2026-12-13 (bulut oturumu; üsttekilerle çelişirse bu geçerlidir)
- **Durum:** T009, T011, T012 ve T013-A **ACCEPTED (kısmi)**; hepsi yalnız `main-rqaht3` üzerinde (`main` = `d432393`, T008 kademe A'da kaldı; `main`'e birleştirme kullanıcının açık isteğiyle, PR ile). Son yeşil Windows CI: 49065145927 (`0c523ec`); taşınabilir klasör artifact'i `sefavoice-portable-windows-x64`.
- **Hiçbir şey gerçek Windows makinede denenmedi.** Kullanıcı Windows'a dönünce topluca: T007 (M1 iki ev), T008-GC, T009-GC, T010-GC, T011-GC, T012-GC, T013-GC. İlk bakılacak: taşınabilir klasördeki exe iki PC'de açılıyor mu (T013 O2).
- **Kullanıcı kararı bekleyenler (dönünce):** Smart App Control; kardeşin ağ türü; T008 kademe B (yapay zekâlı bastırma, yankı önleme).
- **Bulutta yapılabilecek kalan iş:** T012-E (seviye çubuğu/konuşma göstergesi, mikrofon testi, Windows ile başlat, `NsFallback` uyarısı — [görev dosyası](tasks/T012E-arayuz-eksikleri.md)); küçük ertelenmişler (T012-D9…D13, T013-D7…D13, T009-D1…D4). Gerçek ağ ayarı gerektirenler (T009-D1…D3) ölçüm olmadan değiştirilmez.
- **Süreç dersi:** PowerShell/MSVC adımları bulutta koşmaz; her deneme bir Windows CI turudur (≈25 dk). Betikler tanılama çıktısıyla yazılır; uygulayıcı `pwsh`'ı yalnız paket depolarından, sistem dışı kurar.

## Güncel devir — 2026-12-14 (macOS deneme sürümü; üsttekilerle çelişirse bu geçerlidir)

- **Dallar:** `main` = Windows işi (PR #3 ile birleşti). **`main-mac-trial`** = `main` + T015 (macOS Apple Silicon deneme sürümü, ADR-011). `main`'e birleştirme kullanıcının açık isteğiyle yapılır.
- **T015 ACCEPTED (kısmi):** 5 inceleme turu (kayıt: REVIEW.md "T015"). Son CI 49306097476 (`3d63d24`) üç işte yeşil. Çıktılar: `sefavoice-macos-arm64-trial` (Mac), `sefavoice-portable-windows-x64` (Windows) — iki taraf **aynı koşunun** çıktılarını kullanmalı.
- **Mac'te var:** CoreAudio ses (cpal), Anahtar Zinciri, pano, `.app` paketi (ad-hoc imza, en düşük macOS 14.2), işlem hattı iş parçacıklarına öncelik. **Yok:** bas-konuş/kısayollar, tepsi, bilgisayarla başlat, tek örnek denetimi.
- **Bu dalda Windows'u da etkileyen ürün değişikliği:** uyarlayıcıda az paketli aralıkta bildirilen kayıp artık atılmıyor (`adapt.rs`, T015-O8). Yan etkisi T015-D16.
- **Sıradaki:** kullanıcı M1 Mac'te elle dener (T015-GC listesi görev dosyasında). Sonuca göre düzeltme. Gerçek Windows ve gerçek Mac'te bugüne dek **hiçbir şey çalıştırılmadı**.
- **CI notu:** macOS işi koşucuda `lo0` takma adresleri açar (yalnız CI), iki oturum testini 20'şer kez yineler (engelleyici değil); iş ≈60–75 dk sürer.

## Güncel devir — 2026-12-14 akşam (üsttekilerle çelişirse bu geçerlidir)

- **`main` = Windows + macOS deneme sürümü** (PR #4, kullanıcı isteğiyle). Yeni çalışma dalı: **`main-ns-ui`** (`main`'den).
- **İlk gerçek görüşme yapıldı (M1):** M1 Mac ↔ Windows, ayrı evler, doğrudan bağlantı, ≈10 dk, kullanıcı bildirimi; ölçüm yok. Kayıt: REVIEW.md "T015-GC / M1". Kulak izlenimi: ses temiz, gecikme az; **klavye/fare sesi karşıya geçiyor**.
- **Kullanıcının verdiği sıra (2026-12-14, kodlama onayı dahil):** (1) güçlü gürültü engelleme → T008-B; (2) bağlanmayı kolaylaştırma → T016; (3) macOS bas-konuş → T018; ayrıca arayüz sadeleştirme → T017 ("çok karışık duruyor").
- **Kullanıcı kararı:** STUN onayı bir kez verilince hatırlansın (varsayılan yine kapalı; geri alınabilir) — ADR-002 ve SECURITY.md buna göre güncellenecek (T016).

- **Kullanıcının onayladığı yol haritası (2026-12-14, görüş sorusundan sonra "bu sırayla devam et"):** (1) bağlanmayı sağlamlaştır (T016-A, T016-B) ve birkaç farklı ağ çiftinde dene; (2) İngilizce arayüz (T019, T017 ile) + dürüst "bilinen sınırlar"; (3) sessiz alfa (GitHub Releases, SHA256, İngilizce hızlı başlangıç), 5–10 tanıdık çiftle deneme; duyuru (video, Show HN) ancak ondan sonra ve **kullanıcının açık isteğiyle**. Ertelendi: yankı giderme, Linux, isteğe bağlı kendi relay. Yapılmayacak: 3–4 kişilik görüşme. Sürüm yayımlama ve duyuru için ayrıca onay alınır.
