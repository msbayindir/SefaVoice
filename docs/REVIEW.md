# SefaVoice — Bağımsız denetim kaydı

Bu dosya plan ve (ileride) kod incelemelerinin kaydıdır: önem, kanıt, Fable kararı, çözüm durumu, yeniden denetim.

## Açık kalemler
| ID | Önem | Kalem | Nerede kapanacak | Durum |
|---|---|---|---|---|
| T001-O1 | ORTA | İki yönlü davetin **yanıt kodu** bayt biçimi `sv-core`'da yok (yalnız opak `SessionCommand::AcceptInviteResponse`) | T010 (tel protokolüne ekleme; sözleşme değişikliği isteği) | ERTELENDİ |
| T001-Y1 | DÜŞÜK | Taşma sözleşmesi: tüketici durup uyanınca en çok `hedef` kadar (≈40–80 ms) bayat ses bir kez işlenebilir | Yakalama tarafı T002'de **kapandı** (testli); kalan: T004/T005 (TX kuyruğu): tüketici doluluğa **ek olarak yaşa göre** de atar; test edilir | **KAPALI** — TX tarafı T005'te: yaşa göre atma, `sim.rs` `stalled_tx_drops_stale_audio_instead_of_sending_it` |
| T001-Y3 | DÜŞÜK | `ByeReason`'da SAS reddi için ayrı neden yok (UI "kardeşin onaylamadı" diyemez) | T006 başında sözleşme değişikliği isteği (`ByeReason::SasRejected`) — önceden onaylı | **KAPALI** — T006 `5350a65`: `ByeReason::SasRejected` tel kodu 4, testle sabit |
| T001-Y2 | DÜŞÜK | CI `--offline` adımları henüz önbelleksiz (sıfırdan) derlemede sınanmadı; `--offline` build.rs'in kendi ağ erişimini engellemez | `Cargo.lock` değişen ilk koşuda (T002–T004) log kontrolü; T013 | AÇIK |
| T001-D12 | DÜŞÜK | `PanicReport.file` derleme makinesi yolunu taşıyabilir | T013 (`--remap-path-prefix`) | ERTELENDİ |
| T002-GC | — | T002'nin gerçek cihaz kabul kriterleri **ÇALIŞTIRILMADI**: 10 dk loopback (underrun/overrun 0), gerçek WASAPI callback'inde 0 allocation, 44.1 kHz biçim bildirimi, gidiş-dönüş gecikmesi, S6 kategori/ducking | Kullanıcının PC'sinde elle koşu ([T002 "Elle test"](tasks/T002-ses-giris-cikis.md)); SAC kararına bağlı | AÇIK (kullanıcı bekleniyor) |
| T002-D2 | DÜŞÜK | Yakalama QPC zaman damgası ve discontinuity bayrağı halkada atılıyor (AEC referans hizası ve gecikme aracı cihaz zamanını alamıyor) | T008 (AEC hizası gerekirse `sv-core` sözleşme isteği). Not: sink zaten paket başına `CaptureInfo.qpc_position_100ns` alıyor; T005-D1 çözümü sözleşme istemez | ERTELENDİ |
| T002-D7 | DÜŞÜK | Açılış zaman aşımında COM'da takılan thread ayrık kalır (sınırlı, belgeli) | T011/T013 izleme | ERTELENDİ |
| T002-Y3 | DÜŞÜK | Olaysız 2 s (100 ms × 20) sonrası `DeviceLost`: uyku/modern standby/Bluetooth HFP geçişinde yanlış alarm olasılığı; gerçek cihazda DOĞRULANMADI | T011 (yeniden açma + bu senaryoların elle testi) | AÇIK |
| N9, N10 | ORTA | Plan denetimi düzeltmeleri (paralel görevlerin dosya bağımlılığı; `RxStage` alanları) yeniden denetlenmedi | T008 / T009 başlangıcı (T005 incelemelerinde ayrıca ele alınmadı; T005'in "N1–N11" bulguları bunlardan **ayrıdır**, aşağıda `T005-N…` diye geçer) | AÇIK (doğrulama bekliyor) |
| T003-GK | — | T003'te ölçülmeyenler: **gerçek konuşmayla** PLC oranı ve TOC histogramı (ölçümler sentetik sinyalle); libopus C tarafında allocation; **önbelleksiz** MSVC+cmake derlemesi (CI koşuları önbellekliydi; aynı `opusic-sys` 0.7.9 için temiz derleme kanıtı T000/S4'te) | T007 (gerçek ses), T013 (önbelleksiz CI koşusu) | AÇIK (DOĞRULANMADI) |
| T003-D1 | DÜŞÜK | Jitter buffer, yüksek kayıpta gecikme: %50 kayıp + gecikme sıçramasında en büyük kalış 121–140 ms (taban 80–96), ortalama +8…+19 ms; %80'de 340–393 ms (frame'lerin ≈%1'i). Kayıpsızda değişmedi. Benzetim, gerçek ağ değil | T009 (uyarlamalı politika / hedefe geri çekme); belge ve test yorumu düzeltmesi T005 başında | ERTELENDİ |
| T003-D3 | DÜŞÜK | Kimliği doğrulanmış ama hatalı eşten gelen "gelecek" sıra numaralı paket oynatmayı kalıcı öne itiyor (30 ms jitterde ≈%43 geç paket, kendini toparlamıyor). Doğru göndericiyle tetiklenmez | T009 (açıklığı ikinci en uzak paketle ölçme ya da yeniden tamponlama; testli) | ERTELENDİ |
| T003-D4 | DÜŞÜK | Susma sözleşmesi: susmada sıra numarası artmaz, **zaman damgası ilerler**; ilerlemezse ve susma <200 ms ise cümle başı kırpılır (6 frame'e kadar). Son SILENCE paketinin 2–3 kez gönderilmesi önerisi | T005 (gönderici sözleşmesi + test) | **KAPALI** — T005: `sim.rs` `mute_sends_repeated_silence_and_no_plc`, `lost_silence_packets_do_not_clip_talkspurt_start`, `short_silences_with_lost_silence_packets_do_not_clip_restart` |
| T003-D5 | DÜŞÜK | Halka taraması O(kapasite) (64'te sorun yok); kayma denetleyicisi gerçek `rubato` ile uçtan uca sınanmadı; `new_unvalidated_for_measurement` pub+`doc(hidden)` (ürün kodunda kullanılmıyor); yığın gelen taze paketlerde +1 frame atma; `sv-tools` manifestinde kullanılmayan `sv-dsp`/`sv-engine` | T005 (rubato testi, manifest), T009 (tarama) | Kısmen kapalı: rubato testi ve manifest T005'te yapıldı; kalan (halka taraması, +1 frame atma) T009 |
| T004-FZ | — | Fuzz kriteri (hedef başına ≥1 saat, 0 çökme): geliştirici raporuna dayanır, **bağımsızca yeniden koşulmadı**; derlem depoda (895 dosya) | T013 (uzun fuzz koşusu CI/elle) | AÇIK (DOĞRULANMADI) |
| T004-PC | — | "Varsayılanda sıfır dış istek" paket yakalamayla **ÇALIŞTIRILMADI** (elle Windows testi) | Kullanıcının PC'sinde elle; T007 öncesi | AÇIK (kullanıcı bekleniyor) |
| T004-O7 | ORTA | mDNS duyurusu/soketi bu görevde yok (yalnız örnek adı türetimi) | T006'da yapılmaz (yeni bağımlılık + ağ davranışı; ayrı karar, en erken T010) | ERTELENDİ (kapsam kararı) |
| T004-O8 | ORTA | quinn TRACE düzeyinde IP:port basabilir | T005/T013: üçüncü taraf log hedefleri en çok DEBUG; log kanaryası | **KAPALI** — T005: `LogFilter` (üçüncü taraf hedefler varsayılan kapalı, `quinn_udp` hep kapalı), `log_canary` testi |
| T004-D1 | DÜŞÜK | Auth yuvalarında "genç tutma": saldırgan ≈4 doğrulanmış el sıkışma/s ile iki yuvayı 500 ms'den genç tutup meşru katılımcıyı olasılıksal geciktirebilir (kilitleme değil) | SECURITY #8'e yazıldı; T010'da `MAX_AWAITING_AUTH` 3–4 değerlendirilir | KABUL EDİLEN ARTIK RİSK |
| T004-D2 | DÜŞÜK | Ret sonrası ≤2 s kapanış beklemesindeki bağlantılar yuva sayılmıyor; üst sınır yalnız kova (≈20–30 bağlantı) | T006 (bekleme 500 ms'ye kısaltma ya da sınır) | AÇIK |
| T004-D3 | DÜŞÜK | Kararsız testler `pinned.rs` `alpn_mismatch_is_rejected` ve `forget_peer_and_renewed_identity`: başarısız el sıkışmanın kapı yuvası sunucu görevinde geç bırakılıyor, aynı önekten hemen gelen girişim önek başına 1 sınırıyla `Busy` alıyor (geliştirici yük altında sayaçlarla gösterdi; incelemeci kod okumasıyla tutarlı buldu, deneyle yeniden üretmedi) | `1475329`: yalnız test (`wait_gate_idle`, daraltılmış hata eşleşmesi, `refused==0`); CI 47746774904 | **KAPALI** (artığı T004-D11) |
| T004-D4…D10 | DÜŞÜK | 2. tur ertelenenleri: D4/D9/D10 (T006), D5 sabit pencereli tıkanıklık denetleyicisi (T009), D7 anahtar sıfırlama sınırı (SECURITY notu) | Yanında yazılı | ERTELENDİ |
| T004-SC | — | `sv-core` toplu sözleşme isteği: `MAX_AUTH_FAILURES` kaldırıldı; `InviteRevoked` belgesi düzeltildi (tel baytı testle sabit); `TransportError::PeerKeyMismatch`/`RejectedByPeer` eklendi | `1475329` (ana dalda `1868841`); ayrı `sv-reviewer` dar tur: KRİTİK 0, YÜKSEK 0; CI 47746774904 yeşil | **KAPALI** |
| T004-D11 | DÜŞÜK | Başarısız/yarıda kalan el sıkışmadan hemen sonra aynı adresten yeniden deneme `Busy` alabilir (TLS reddinde ms mertebesi; istemci el sıkışma ortasında düşerse 3 s'ye kadar) | Otomatik yeniden bağlanmayı yazan görev (T006/T011): `AuthRejected(Busy)` için sınırlı bekleme (birkaç yüz ms … 3 s) | **KAPALI** — T006: `AuthRejected(Busy)` için 300 ms…3 s, 6 deneme (≈10,5 s) sınırlı bekleme |
| T004-D12 | DÜŞÜK | `From<NetError> for TransportError` kayıplı: Auth reddi/sürüm uyuşmazlığı `NotConnected` görünür (güvenlik sonucu yok; UI yanlış neden gösterebilir). `wait_gate_idle` yalnız TLS öncesi kapıyı izler | T005/T006: UI hata metni `NetError`'dan üretilir ya da yüksüz karşılıklar için sözleşme isteği; yardımcıya belge notu | **KAPALI** — T006: UI hata metinleri `NetError`'dan üretiliyor |
| T005-GC | — | T005'in gerçek cihaz kriterleri **ÇALIŞTIRILMADI**: gerçek mikrofon → QUIC → kulaklık; 30 dk'da underrun/overrun 0; ilk ağızdan-kulağa gecikme ölçümü. Windows'ta denormal hız oranı da görülmedi (T005-D5) | Kullanıcının PC'sinde elle koşu ([T005 "Elle test"](tasks/T005-pipeline-ve-yerel-gorusme.md)); SAC kararına bağlı | KISMEN: gerçek cihazda 60 s ve **30 dk** koşuları `CLEAN` (PC-A, 2026-12-07; ayrıntı [HANDOFF](HANDOFF.md)); duyulan "cızırtı" işlenmemiş ortam gürültüsü (T008). Kalan: ağızdan-kulağa gecikme ölçümü, ortam bilgisi kaydı, oyun yükü altında koşu |
| T005-D1 | DÜŞÜK | Susturma açılışında, **yakalama ≥50 ms takılmışken** açılır ve cihaz birikimi ≥7 ms aralıklı parçalarla gelirse, susturma sırasında yakalanmış ses gönderilebiliyor (ölçüm, release, sahte cihaz: 2 paket = 40 ms, genlik 0,27; paket paket 6 ms aralıkta 5 paket gönderildi, alıcıda çalınmadı). "Kalanı 5 ms içinde gelir" sezgiseldir, garanti değil | **T006** (seri görev): açılış anının QPC değeri atomiğe yazılır, sink bundan eski damgalı paketleri atar/sıfırlar; testli. Sözleşme değişikliği gerekmez | **KAPALI** — T006 `03992bf` + `973aa90`: QPC tabanlı kesim, tek paylaşılan `CaptureCut`; test düzeltme kapatılınca kalıyor (dişi var). Gerçek cihazda QPC tabanı DOĞRULANMADI (T006-GC); artığı T006-D2 |
| T005-D2 | DÜŞÜK | `Controller::attach` public ve susturulmamış başlamış pipeline'ı kabul ediyor; denetleyici PTT yapılandırmasını tutmuyor (PTT kullanıcısında ilk `SetPtt`'ye kadar mikrofon açık başlayabilir) | T006: yalnız `start_pipeline`; `attach` uyuşmazlığı reddeder; PTT yapılandırması denetleyicide | **KAPALI** — T006: `start_pipeline` + `check_start_config`; PTT yapılandırması denetleyicide |
| T005-D3 | DÜŞÜK | Normal susturma açılışında cümle başından 10 ms (frame sınırı) / 20 ms (frame ortası) atılır; nadir yarışta +1 periyot +5 ms | Kabul edilen davranış (gizlilik kuralının bedeli); T007'de kulakla değerlendirilir | KABUL EDİLDİ |
| T005-D4 | DÜŞÜK | Pipeline thread'i tam `apply_command` ile sayaç artışı arasında panikle düşerse `confirmed` o pipeline için true olmaz (kapalı-güvenli: UI "uygulanıyor"da kalır) | T006: restart'ta sayaç uzlaştırması ya da UI'da zaman aşımlı uyarı | Kısmen: UI'da 1 s onaysızlık uyarısı T006'da yapıldı; sayaç uzlaştırması T011 |
| T005-D5 | DÜŞÜK | Windows CI `denormal` testinin oran satırını göstermiyor (`--nocapture` yok); oran yalnız Linux'ta ölçüldü | T006 ile birlikte `ci.yml` adımı (entegratör) | **KAPALI** — T006: CI denormal `--nocapture` adımı; Windows oranı 0,99–1,00 (debug, CI koşucusu) |
| T005-D6 | DÜŞÜK | Alıcıda frame süresi şeridi 200 ms bekler: 200 ms içinde ikinci meşru geçişte kayıp ≈ kalan bekleme + jitter hedefi (en kötü ≈240 ms) | T009: frame süresi değişimleri ≥1 s aralıklı; test | ERTELENDİ |
| T005-D7 | DÜŞÜK | Gecikmesini yanlış (0) bildiren 100 ms'lik TX aşaması kısa susturmada susturma **öncesi** sesi açılıştan sonra gönderir (≈+80 ms; susturma sırasındaki ses değil) | T008: her aşama `latency_samples()` doğru bildirir, testle sabitlenir | ERTELENDİ |
| T005-SC | — | Sözleşme/belge istekleri: `SessionCommand` PttGate belgesi (`Controller::set_ptt_gate` kullanılır); `sv-net` `tx_wake_signal` belgesindeki "onay bekliyor" ifadesi (onay 2026-12-07 verildi); `sv-net`'te `EndpointOptions`/TX kuyruk politikası erişimcisi (şimdilik `for_transport`/`check_transport` yeterli); isteğe bağlı `EngineEvent::LocalMediaState` | Belge düzeltmeleri T006 başında entegratör sırasıyla (`ByeReason::SasRejected` ile birlikte); erişimci ve olay T012'de gerekirse | **KAPALI** — belge düzeltmeleri T006 `5350a65`; erişimci/olay istekleri gerekirse T012 |
| T006-GC | — | T006'nın iki-PC kriterleri **ÇALIŞTIRILMADI**: LAN'da çift yönlü şifreli ses (15 dk), yeniden başlatmadan sonra davetsiz arama, paket yakalamada yalnız eş trafiği, pencere gizliyken sesin sürmesi; WASAPI damgasının QPC tabanı (T005-D1 çözümünün gerçek cihazdaki geçerliliği) | Kullanıcı + kardeşi ([T006 "Elle test"](tasks/T006-oturum-ve-lan-gorusmesi.md)); T007 ile birlikte | AÇIK (kullanıcı bekleniyor) |
| T006-O3 | ORTA | Yeniden başlatmadan sonra davetsiz arama, eşin adresi elle girilirse çalışıyor (adres yalnız bellekte). Görev metni "son bilinen adresle" diyor | **Kullanıcı onayı 2026-12-07 ("saklansın")**: son eş adresi `sv-secrets` DPAPI kaydında (kayıt v2, v1 okunur) saklanır; "eşi unut" adresi de siler; adres loglanmaz. T007 hazırlığında, entegratör sırasıyla | **KAPALI** — `c5cfbb1` (kayıt v2, 171 B; v1 okunur, yazınca yükseltilir; unut/yenile/eş değişimi adresleri siler). Bağımsız inceleme 2026-12-12: KABUL. Artıkları T007H-O1, T007H-O3, T007H-D… |
| T007H-O1 | ORTA | Sürüm geri dönüşü: yeni sürümün yükselttiği (v2) kaydı **eski** ikili `Corrupt` sayar, "Kayıt dosyası okunamadı" gösterir; veri kaybolmaz, yeni sürüme dönünce kayıt açılır. Belgelenmemişti | Belge notu: [SECURITY §5](SECURITY.md) (yazıldı); paketleme/sürüm notu T013 | KAPALI (belge) — T013'te sürüm notuna girer |
| T007H-O3 | ORTA | Gelen bağlantıda görülen (NAT sonrası, kısa ömürlü olabilen) kaynak adres saklanan listenin **başına** yazılıyor; kullanıcının verdiği/davetten gelen kararlı adres geriye düşüyor | **T010**: aday sıralaması ve saklama politikası (kararlı adres önce) | **KAPALI** — T010 `48f3f8c` (testli; 2. inceleme mutantları öldü) |
| T007H-D1 | DÜŞÜK | Saklanan adreste `PeerKeyMismatch` (adres başkasına geçmiş) ölümcül sayılıyor; listedeki diğer adresler denenmiyor | **T010** | **KAPALI** — T010 `48f3f8c` (FSM testli); artıkları T010-D-C/D/E |
| T007H-D3 | DÜŞÜK | IPv6 adresi kabul ediliyor ama uç nokta yalnız IPv4'e bağlı; kapsam kimliği (scope id) düşüyor; IPv4-eşlemeli adresler saklarken tekilleştirilmiyor | **T010** (çift yığın + kanonik biçim) | KISMEN — kanonik biçim ve kapsam kimliği reddi T010'da; çift yığın soket açık (T010-D-IPv6) |
| T007H-D4 | DÜŞÜK | Adaylar sırayla deneniyor (ölü aday başına ≈5 s) | **T010** (paralel deneme) | **KAPALI** — T010 `48f3f8c` (kademeli paralel, 300 ms) |
| T007H-D7 | DÜŞÜK | Tek seferlik `.github/workflows/probe-stun.yml` hâlâ depoda | **T010** (kaldırılır) | **KAPALI** — T010 `a49b497` |
| T007H-B | — | Bakım turu (2026-12-12): serde yank, fuzz belge/tohum üreticisi, test boşlukları (M13, M17), `…_unchecked` release derlemesinden çıkarıldı | `82717a1`, `bb056f8`, `d219b23`, `83e6042` (birleştirme `d1e124c`); dar `sv-reviewer`: KABUL (KRİTİK/YÜKSEK/ORTA 0); Windows CI 48968632611 iki iş de yeşil | **KAPALI** |
| T007H-B-D1 | DÜŞÜK | `cargo test --release` `session_quic` için `--features sv-engine/test-util` ister (CI'da release testi yok); bütçe testi üst payı 4 s ("tam 20 s"yi değil "bütçe var"ı kanıtlar); testin Windows süresi ayrıca ölçülmedi (CI'da geçti) | T010 geliştiricisi `session_quic`'e dokunurken: testi aynı `cfg` ile kapıla; payı Windows ölçümüne göre daralt | KISMEN — release test derlemesi T010'da düzeldi; artığı T010-D-F |
| T010-GC | — | T010'un elle kriterleri **ÇALIŞTIRILMADI**: gerçek ağ matrisi (ev NAT↔ev NAT, ev NAT↔hotspot/CGNAT, IPv6, overlay; başarı ve süre), paket yakalama (varsayılanda sıfır dış istek; STUN açıkken yalnız yapılandırılan sunucu), eski pakete (`8a09de1`) karşı karışık sürüm, çok kartlı/VPN'li makinede aday listesi | Kullanıcı + kardeşi ([T010 "Elle test"](tasks/T010-nat-ve-yeniden-baglanma.md)); T007/M1 ile birlikte | AÇIK (kullanıcı bekleniyor) |
| T010-O-A | ORTA | Gerçek QUIC yakınsama testi `KeepLeg` yolunu zorunlu kılmıyordu | T010-B `e859c69`: sayaç iddiası; `KEEP_LEG` kapatılınca 2 test kalıyor (incelemeci doğruladı) | **KAPALI** |
| T010-D-A…F | DÜŞÜK | T010 2. inceleme düşükleri (A, C, D, E, F) | T010-B `e859c69` + `d866a9d`; iki dar inceleme (son: KABUL). B (karışık sürümde ≈0,4 s yeniden bağlanma) kabul edildi | **KAPALI** |
| T010-B-D1 | DÜŞÜK | `try_pin`: elenmiş adres listesi kayıt yazımından **önce** temizleniyor; yazım başarısız olursa eski eşin listesi boşalmış olur (bir kez yeniden dener; güvenlik etkisi yok). "Ara" yeniden deneme testinde 3 iddia eksik (davranış incelemecinin sondasıyla doğru) | `session.rs`'e dokunan bir sonraki görevde (T009/T011/T012) | AÇIK (ertelendi) |
| T008-GC | — | T008 kademe A'nın elle kriterleri **ÇALIŞTIRILMADI**: gerçek mikrofonla dinleme (`Ham`/`Hafif`: fan/uğultu, ünsüzler, arka planın "nefes alması", konuşma başında seviye sıçraması), görüşme sırasında kip değişiminde tık, susturma kuyruğu, PC'de `call.exe --ns light` süreleri; AGC'nin sessiz konuşanda arka planı yükseltmesi (varsayılan ↔ `max_output_noise_level_dbfs = −60` karşılaştırması) | Kullanıcı ([T008 görev dosyası](tasks/T008-dsp-ve-ai.md)) | AÇIK (kullanıcı bekleniyor) |
| T008A-D1…6 | DÜŞÜK | 2. inceleme düşükleri: (1) AGC2 sessiz konuşanda duraklama gürültüsünü ≈−46 dBFS'e çıkarır (sentetik; SNR korunur; koddaki "≤ −50 dBFS" beyanı tutmuyor); (2) `dsp_eval` SI-SDR'si hizalamaya duyarlı (sonora'da 2,3–5,5 dB ceza; sıralamayı ters çevirebilir) — **kademe B bake-off'undan önce düzeltilmeli**; (3) `call --ns raw`'ın gerçekten `Ham` zincir kurduğunu sınayan test yok; (4) nnnoiseless'ın ürüne geri sızmasını engelleyen CI denetimi yok; (5) `cfg` kapılı enum varyantı özelliği toplamsal olmaktan çıkarıyor (`#[non_exhaustive]`); (6) soğuk-çocuk testi her hatayı kabul ediyor | T008 kademe B'nin ilk işi (aynı dosyalar); (1) dinlemeden sonra karar | AÇIK (ertelendi) |
| T008A-F10 | DÜŞÜK | Kip için iki doğruluk kaynağı (`DspControl` ↔ denetleyici `ns_mode`); kutu kalıcı değil | T012 | AÇIK (ertelendi) |
| T008A-S | Süreç | Görev içinde entegratör onayıyla yetkili liste dışı düzenlemeler: `sv-dsp`/`sv-tools`/`sv-engine` `Cargo.toml` + `Cargo.lock` (yalnız iç kenarlar), `sv-dsp/src/lib.rs`, `sv-engine/src/session.rs` (dar ekleme), `ci.yml` (bir adım), `pipeline/tx.rs` (**yalnız yorum**), `licenses/third-party/` | Kayıt | KAPALI |
| T010-D-IPv6 | DÜŞÜK | Çift yığın (IPv6) soket yok — `socket2` bağımlılığı ister | M1 sonrası entegratör kararı (gerçek ağda IPv6 gerekip gerekmediğine göre) | KAPANDI → T024 (ayrı yalnız-IPv6 soket; çift yığın değil) |
| T010-U | — | UPnP uygulanmadı | Kullanıcı kararı "modeme dokunmayalım" (2026-12-12); kullanıcı isterse yeniden açılır | ERTELENDİ |
| T006-D1 | DÜŞÜK | Çapraz bacak kuralı ADR-002 Ek A'nın basitleştirilmişi (`leg_id`/`KeepLeg` yok): bayat bacakta 15 s'ye kadar bağla-kapat çalkalanması; asılı arama yeni aramayı 15 s'ye kadar bekletebilir; kapatma sırasında iptal edilen arama eşte "kapattı" görünebilir; bayat sabit-kip bacak `Listening`'de kabul edilebilir (kuramsal) | T010 (Ek A kural 1/2; gecikme/kayıp vekilli gerçek QUIC yakınsama testi CI'a) | ERTELENDİ |
| T006-D2 | DÜŞÜK | WASAPI `timestamp_error` bayrağı iletilmiyor; damgası 0 olan paket yalnız 5 ms sezgiseline kalıyor | T011 (`sv-audio-io`): hatalı damga 0 sayılıp tutma penceresinde atılır | ERTELENDİ |
| T006-D3 | DÜŞÜK | Olay kuyruğu (256) taşarsa en yeni olay atılır; SAS istemi atılırsa onay düğmesi çıkmaz (kapalı-güvenli). Kuramsal: eski SAS kelimeleri yeni bağlantıda kalabilir (kelimeler eşle uyuşmaz) | T012: SAS istemi bağlantı nesil numarasıyla eşlenir; kritik olay sınıfı atılmaz; `dropped_events` istatistik ekranında | ERTELENDİ |
| T006-D4 | DÜŞÜK | Pano: sahip pencere oluşturma hatasında davet baytları sıfırlanmadan serbest kalır; sıfırlama derleyicice elenebilir (volatile değil) | T013 (sertleştirme): `Owner::new` tampon öncesine; `write_volatile` + `compiler_fence` | ERTELENDİ |
| T006-D5 | DÜŞÜK | T005 testi `pipeline_threads::realtime_fake_devices_two_pipelines` yük altında bir kez kaldı (`rx_concealed 10 > rx_late 7`); sonraki 15+ turda görülmedi | T013 (kararsız test taraması) | AÇIK |
| T006-D6 | DÜŞÜK | Davet adayı tek adres (varsayılan rotanın IPv4'ü; çok kartlı/VPN'li makinede yanlış olabilir, IPv6 yok); `RenewIdentity` yeniden başlatınca geçerli; reddedilen `engine_event` atılıyor; SAS kelimeleri sözde-kelime (ı/i, ö/o karışabilir) | T010 (adaylar), T011 (`engine_event`), T012 (kelime listesi kullanılabilirliği T007'de kulakla değerlendirilir) | ERTELENDİ |

## Kod incelemeleri
Görev başına kayıtlar aşağıda: [T000](#t000--spike-incelemesi-2026-12-07), [T001](#t001--workspace-ci-sv-core-2026-12-06), [T002](#t002--ses-gç-ve-loopback-2026-12-07), [T004](#t004--kimlik-davet-güvenli-transport-2026-12-07), [T003](#t003--codec-jitter-buffer-resampler-2026-12-07), [T005](#t005--pipeline-ve-yerel-quic-loopback-2026-12-07), [T006](#t006--oturum-eşleşme-asgari-arayüz-2026-12-07).

## Plan denetimi (2026-12-06)

### P1 Mimari denetim (Plan ajanı, Opus)
| ID | Önem | Bulgu | Fable kararı | İşlendiği yer |
|---|---|---|---|---|
| F01 | KRİTİK | RX pipeline'ı hangi saatin sürdüğü tanımsız | Kabul | ADR-006, §3.2 |
| F02 | KRİTİK | Hole punch, rol ve çapraz bağlantı tasarımı yok | Kabul; yöntem seçimi S1'e bağlı | ADR-002, T000/S1 |
| F03 | YÜKSEK | Yeniden bağlanma yalnızca istemci göçüne dayanıyor | Kabul | ADR-002, §3.5 |
| F04 | YÜKSEK | Tıkanıklık denetiminin sabit hızlı sese etkisi | Kabul | ADR-001, S2 |
| F05 | YÜKSEK | Gecikme bütçesi eksik; 40 ms ulaşılamaz | Kabul; kullanıcıya açık not | §3.7 |
| F06 | YÜKSEK | 64 kbps ile FEC çelişkisi | Kabul; iki profil | ADR-004, S4 |
| F07 | YÜKSEK | Gizli paylaşılan dosyalar | Kabul | §3.1 |
| F08 | YÜKSEK | T005 çok büyük; ağ türü geç öğreniliyor | Kabul (T005–T007 bölündü, Faz 0 eklendi). "Ağ türünü şimdi sor" **kısmen**: kullanıcı bilinmediğini zaten belirtti → soru yerine 5 dk'lık kontrol adımı | §4, §7.2 |
| F09 | YÜKSEK | Nesnel olmayan kapılar | Kabul; iki eşik bilerek "sonra sabitlenecek" işaretli | §5 |
| F10 | YÜKSEK | Sürüm pazarlığı ve Auth baytları tanımsız | Kabul | §3.3, §3.4 |
| F11 | ORTA | AEC referans hizası; TX/RX önceliği | Kabul | ADR-005, §3.2 |
| F12 | ORTA | eframe/tray yaşam döngüsü doğrulanmamış | Kabul | ADR-007, S3 |
| F13 | ORTA | 16 kHz modeller doğal sese aykırı; model bütünlüğü | Kabul | ADR-005 |
| F14 | ORTA | Mute/deafen/PTT/DTX semantiği yok | Kabul | §3.6, ADR-003 |
| F15 | ORTA | Bekleyen yuva DoS'u | Kabul | §3.4 |
| F16 | ORTA | Log/hata politikası yok | Kabul | ADR-010 |
| F17 | DÜŞÜK | Raw Input ayrıntıları doğrulanmamış | Kabul | ADR-007, §7 |
| F18 | DÜŞÜK | Ducking tetikleyicisi | Kabul | ADR-003 |
| F19 | DÜŞÜK | Model kimliği iddiası | Kısmen: oturum modeli sistem bilgisinden; `opus` için reviewer beyanı eklendi | §1 |

### P2 Güvenlik denetimi (Explore ajanı, Opus)
| ID | Önem | Bulgu | Fable kararı | İşlendiği yer |
|---|---|---|---|---|
| S-01 | YÜKSEK | Daveti ilk okuyan sessizce kalıcı eşleşir | Kabul | §3.4 eşleşme, §3.5 |
| S-02 | YÜKSEK | İptal edilebilirlik tanımsız | Kabul | ADR-008 |
| S-03 | YÜKSEK | TLS doğrulayıcı tarifi yok | Kabul | §3.4, ADR-001 |
| S-04 | ORTA | HMAC tarifi eksik | Kabul | §3.4 |
| S-05 | ORTA | 0-RTT / oturum sürdürme | Kabul | ADR-001 |
| S-06 | ORTA | Auth öncesi yüzey ve DoS | Kabul | §3.3, §3.4 |
| S-07 | ORTA | mDNS gizliliği | Kabul | ADR-002 |
| S-08 | ORTA | Pano ve davet ömrü | Kısmen: biçim bayrakları ve 5 dk kabul; **yapıştırmadan sonra panoyu silme reddedildi** (kullanıcının panosuna müdahale; bayraklar + kısa ömür + tek kullanım yeterli) | ADR-002 |
| S-09 | ORTA | Hiçbir düzeyde sır loglanmamalı | Kabul | ADR-010 |
| S-10 | ORTA | Depo seçimi ve eş kaydı bütünlüğü | Kabul; DPAPI seçildi | ADR-008 |
| S-11 | ORTA | DLL arama sırası | Kabul | ADR-009 |
| S-12 | ORTA | Model bütünlüğü | Kabul | ADR-005 |
| S-13 | ORTA | Yükseltme | Kabul | ADR-007 |
| S-14 | ORTA | Tedarik zinciri / derleme | Kabul; `cargo vet` ertelendi (iki kişilik özel proje için orantısız; cargo-deny + sabitleme yeterli görüldü) | §5 CI, §6, T001 |
| S-15 | ORTA | Reviewer'da Bash | Kısmen: worktree + temizlik kontrolü kabul; izin listesi yerine kullanıcı onaylı kısıtlayıcı kanca | §8 |
| S-16 | DÜŞÜK | Sürüm / downgrade | Kabul | §3.3 |
| S-17 | DÜŞÜK | STUN/UPnP; sıfır çıkış T004'ten itibaren | Kabul | ADR-002, ADR-008 |
| S-18 | DÜŞÜK | Tek-örnek IPC | Kabul | §6 |
| S-19 | DÜŞÜK | SAS tarifi | Kabul | §3.4 |
| S-20 | ORTA | Test kapsamı | Kabul | §5 |

### P3 Yeniden denetim 1 (Explore ajanı, Opus) — Revizyon 2 üzerinde
Sonuç: 13 YÜKSEK+ bulgudan 7'si KAPALI (F01, F05, F06, F10, S-01, S-02, S-03), 6'sı KISMİ (F02, F03, F04, F07, F08, F09) ve **3 yeni YÜKSEK** (N1–N3) bulundu. Hiçbir şey ölçülmüş gibi sunulmamış; tüm görevler PLANNED.

| ID | Önem | Bulgu | Fable kararı ve düzeltme |
|---|---|---|---|
| F02 kalan | KRİTİK | S1'in geçme ölçütü ve başarısızlık planı yok; çapraz bağlantı kuralı yalnızca yeniden bağlantıda | Kabul → ADR-002: ölçüt, 3 basamaklı başarısızlık sırası, kural tüm akışlara genişletildi |
| F03 kalan / N3 | YÜKSEK | "Küçük anahtar arar" kuralı, karşı tarafın adresi değişince kimsenin aramamasına yol açıyor; toplam pencere yok | Kabul → iki taraf da eşzamanlı arar, çapraz bağlantı tekilleştirilir; 60 s pencere |
| F04 kalan | YÜKSEK | "Gerekirse" ölçülebilir değil | Kabul → ADR-001 karar kuralı (%1 eşik) |
| F07 kalan / N1 | YÜKSEK | `pipeline.rs`'e üç paralel görev yazmak zorunda | Kabul → `sv-core` genişleme noktaları + entegratör sırası; `lib.rs`/crate `Cargo.toml` T001'de |
| N2 | YÜKSEK | DPAPI deposunun T011'den önce sahibi yok | Kabul → `sv-secrets` crate'i, sahibi T004 |
| F08 kalan | YÜKSEK | M1 çift CGNAT'ta geçemez | Kabul → ağ kontrolü T007 için engelleyici; overlay'li M1 yolu tanımlandı |
| F09 kalan | YÜKSEK | Öznel ifadeler, AI seçim kuralı, M1 satırları | Kabul → §5 ve §4 M1 kapısı |
| N4 | ORTA | T010'un yetki alanı dar | Kabul → T010 tüm `sv-net` + `session.rs` |
| N5 | ORTA | Gecikme kapısı tahminden sıkı | Kabul → geçme ≤140 ms, esnek hedef ≤100 ms; toplam 73–142 olarak düzeltildi |
| N6, küçükler | DÜŞÜK | SAS etiketi, ALPN testi, TLS 1.2 hatası, "eşi unut" etkin görüşme, eşleşmiş akışta Auth yok | Kabul → §3.4, §5, ADR-008 |

### P4 Yeniden denetim 2 (Explore ajanı, Opus) — Revizyon 3 üzerinde
Sonuç: önceki 9 kalemin **tümü KAPALI**. Revizyonun getirdiği yeni bulgular:

| ID | Önem | Bulgu | Fable kararı ve düzeltme |
|---|---|---|---|
| N7 | YÜKSEK | İki yönlü davette çapraz bağlantı + "ilk kullanımda biter" → Auth kapanan bacakta başarılı olursa eşleşme rastgele kırılır | Kabul → §3.4: davet ilk Auth'ta katılımcı anahtarına bağlanır, aynı anahtardan ikinci Auth kabul; ses tekilleştirmeden sonra başlar; S1 ölçütüne eklendi |
| N8 | ORTA | Role göre TLS kuralları eksik; yanıt kodu içeriği tanımsız | Kabul → ADR-002 yanıt kodu, §3.4 iki rolde sabitleme |
| N9 | ORTA | Paralel görevler sahip olmadıkları dosyalara bağımlı | Kabul → `controller.rs`, olay/komut tipleri, rapor tesisatı T004'te |
| N10 | ORTA | T009/T008'in ihtiyaç duyduğu alanlar | Kabul → `RxStage`; T009 yetki alanı genişledi |
| N11 | ORTA | S1 yanlış başarısızlık verebilir | Kabul → NAT ölçütü yalnızca doğrulanmış NAT çiftinde bağlayıcı |
| — | DÜŞÜK | S1 satırı ifadesi; 140 ms geçme sınırı en kötü tahminin 2 ms altında | İfade düzeltildi; sınır medyan olduğu için korundu |

**Durum:** N7–N11 düzeltmeleri bu revizyona işlendi ancak **üçüncü bir bağımsız turla yeniden denetlenmedi** (kör döngüden kaçınmak için üç denetim turunda duruldu). Belge yazımı sırasında `docs/REVIEW.md`'ye "N7–N11 kapanışı T000/S1 ve T004 incelemesinde doğrulanacak" maddesi açık kalem olarak girer; S1'in geçme ölçütü N7'yi doğrudan sınar.

## T000 — spike incelemesi (2026-12-07)
İki bağımsız `sv-reviewer` koşusu (yazarlardan ayrı ajanlar; kod değiştirmediler). Yerelde SAC yüzünden cargo çalıştırılamadı; doğrulama CI logları ve artifact'ları, dal diff'leri ve crate kaynakları üzerinden yapıldı. `cargo deny`/`cargo audit` spike'larda **koşmadı**.

**Hüküm: KRİTİK 0, YÜKSEK 0.** Yetkili dosya dışına çıkılmadı; dış ağ isteği, sır/anahtar/IP sızıntısı yok; action SHA'ları gerçek; runner sayıları PC-A sayısı gibi sunulmamış.

| ID | Önem | Bulgu | Fable kararı | Durum |
|---|---|---|---|---|
| T000-O1 (dsp) | ORTA | S4/S5 `cargo fmt --check`'ten geçmiyor; workflow'da fmt/clippy yok | Düzeltme implementer'a atandı | Düzeltme bekleniyor |
| T000-O2 (win) | ORTA | S3/S6 RESULT.md ortam CPU kaydı koşuya göre yanlış | Düzeltildi (`d337b42`) | Kapalı (yeniden incelenmedi; yalnız belge) |
| T000-O3 (dsp) | ORTA | DFN3 "30 ms" tanımı: hop hariç; hop dahil 40 ms | ADR-005 Ek A'ya işlendi; RESULT düzeltmesi atandı | ADR kapalı; RESULT bekleniyor |
| T000-O1 (net) | ORTA | Çapraz bağlantı tekilleştirmesi: yedek yol / aynı yönde çoklu bacakta iki taraf farklı bacağı kapatabilir; loopback'te hiç tetiklenmedi | **Tasarım değişikliği:** ADR-002 Ek A (exporter türevli bacak kimliği + `KeepLeg`); T004/T010'a zorunlu bozmalı test | Tasarım yazıldı, **bağımsız doğrulanmadı** → T004 incelemesinde |
| T000-O2 (net) | ORTA | "Sabitli SPKI + başka anahtarla imza" negatif testi yok (kod incelemesinde doğru) | T004'te zorunlu test (ADR-001 Ek A) | T004'e ertelendi — gerekçe: spike atılabilir kod; ürün doğrulayıcısı T004'te yeniden yazılır |
| T000-O3 (net) | ORTA | S2 kararının kanıtı yalnız runner/loopback; quinn zamanlayıcı etkisi ayrıştırılmadı; taban takılmayı çözmüyor | Karar korunur (özel denetleyici), sınırlar ADR-001 Ek A'da; T007'de gerçek ağda yeniden ölçüm | Ertelendi (T007) |
| DÜŞÜK'ler | DÜŞÜK | dsp D1–D8, win D2/D6/D7, net D1–D7 | RESULT.md düzeltmeleri atandı; ürüne dair olanlar ADR eklerine taşındı (MMCSS `!Send`, callback'te kilit yok, sınırsız kanal yok, Auth zaman aşımı, PKCS#8 sıfırlama → T002/T004 checklist) | win+net kapalı; dsp bekleniyor |

**Ölçülemeyenler (başarı sayılmaz):** S6'nın tamamı (ses cihazı yok); S3 karar kuralı (gerçek GPU/tray tıklaması yok); S1 gerçek LAN ve iki-NAT; tüm PC-A/PC-B süre ölçümleri. Neden: PC-A'da Smart App Control, tek PC. Bkz. ADR-009 Ek A.

### Açık kalemlerin güncel durumu
- **N7 (YÜKSEK → "S1 kanıtı var, T004'te kapanır"):** loopback'te doğrulandı (ilk Auth bağlar, aynı anahtar kabul, başka anahtar ret, bacak yarışında `binds == 1`). Açık: gerçek ağ, çoklu bacak (T000-O1 net), "ses tekilleştirmeden sonra başlar", T004 incelemesi. T004 kabulünü engeller, T001'i engellemez.
- **N8 (ORTA):** iki rolde sabitleme ve yalnız tek yönlü host'ta bilinmeyen anahtar kabulü çalışma zamanında doğrulandı; yanıt kodu içeriği uygulanmadı → T004/T010.
- **N9, N10 (ORTA):** değişmedi → T005/T008/T009 incelemesinde.
- **N11 (ORTA):** S1 kapsamında **kapalı** (NAT ölçütü "ÇALIŞTIRILAMADI" olarak raporlandı, yanlış başarısızlık üretmedi; elle koşu talimatı önkoşulu taşıyor).

## T001 — workspace, CI, `sv-core` (2026-12-06)
Uygulama: `sv-implementer` (dal `main-rqaht3`, `e0adffe` + `83d726f`, `8c8d149`, `e16f9ec`, `ea282fd`, `7d9d5ed`). İnceleme: ayrı `sv-reviewer`, 2 tur; kapıları kendi yeniden çalıştırdı, CI loglarını kendi okudu. **Sonuç: KRİTİK 0, YÜKSEK 0; kabul.**

Kanıt (GitHub `windows-latest`, Windows Server 2025 10.0.26100, rustc 1.100.1; PC-A/PC-B **değil**): CI koşusu 47718798761 (`7d9d5ed`) — fmt, check, clippy `-D warnings`, test (`sv-core` 54 birim + 17 doctest), release, `cargo deny` (advisories/bans/licenses/sources ok, istisnasız), `cargo audit` (418 crate, bulgu yok); dumpbin: 5 exe yalnız KERNEL32/ntdll/api-ms-win-core-synch (exe'ler henüz boş iskelet); olumsuz örnekler ret üretti (git kaynağı rc 8, lisans rc 4). Önceki koşular: 47715070185 KALDI (ilk), 47716254789 geçti.

| ID | Önem | Bulgu | Karar | Durum |
|---|---|---|---|---|
| O1 | ORTA | "Yanıt kodu" `AuthResult` ile karıştırılmış; yanıt kodu tipi yok | Etiket düzeltildi; tip T010'a ertelendi (T010 zaten "tel protokolüne ekleme" diyor) | Ertelendi → T001-O1 |
| O2 | ORTA | SAS çift onayı mesajı, SAS'ı UI'ya taşıyan olay, mute/deafen/NS komutları yok | Donmadan eklendi: `ControlMessage::SasConfirmed` (0x0A), `EngineEvent::SasReady/PeerConfirmedSas`, `SessionCommand::SetMuted/SetDeafened/SetNsMode` | Kapalı (2. tur) |
| D1/D2 | DÜŞÜK | "En eskiyi at" üreticiye yüklenmiş; `rtrb` üreticisi öğe çıkaramaz | Yeni bağımlılık/unsafe halka yok. Sözleşme: birikmeyi **tüketici** en eskiyi atarak önler; dolu kuyrukta üretici yeniyi sayaçla düşürür; bloklama yok ([ARCHITECTURE §2](ARCHITECTURE.md)) | Kapalı; artığı T001-Y1 |
| D3, D4, D7, D15 | DÜŞÜK | dumpbin sağlamlığı; `cargo deny --locked`; araç zinciri sabit değil; `--offline` yok | Düzeltildi (toolchain `1.100.1`) | Kapalı; D15 artığı T001-Y2 |
| D8–D11, D13 | DÜŞÜK | Aday adres denetimi, ayrılmış alan, ileri uyumluluk kuralı, aritmetik/indeks lint'leri, panik kancası testi | Düzeltildi | Kapalı |
| D5, D6 | — | Sapma: CI izni `read-all` yerine daha dar `contents: read`; deny/audit `ubuntu-latest`'te (hedef grafiği Windows) | Kabul edilen sapma | Kayıt |
| D12 | DÜŞÜK | Panik raporunda derleme yolu | T013 | Ertelendi |
| D14 | DÜŞÜK | cargo 1.100 "unused dependency" manifest uyarıları (184) iskelet crate'lerde | Crate'ler doldukça kaybolur; T005 kabulünde sıfır olmalı | Kabul |
| Y1–Y3 | DÜŞÜK | 2. tur yeni bulguları | Yukarıdaki "Açık kalemler" | Açık |

Ek doğrulamalar: cargo metadata (255) ile cargo-deny (248) paket farkı Windows derlemesine girmeyen platform fazlalığıdır — denetim dışı crate yok. tract/DFN3 `Cargo.lock`'tan tamamen çıktı ([ADR-005 Ek B](adr/ADR-005-dsp-ve-ai.md)). **Doğrulanamayan:** Action SHA'larının etiket karşılığı (API 403); ilk koşuda `deep_filter`'ın cargo-deny grafiğinde görünmemesinin kök nedeni (T008'de AI bağımlılığı eklenirken `cargo deny list` ile aday crate'in grafikte olduğu gösterilmeli).

## T002 — ses G/Ç ve loopback (2026-12-07)
Uygulama: `sv-implementer` (ayrı worktree; `fa9b33f`, `117e6ee`, `9174864`; ana dalda `d07e19d`). İnceleme: ayrı `sv-reviewer`, 2 tur; Linux kapılarını kendi çalıştırdı (yük altında 15 tekrar dahil), CI loglarını kendi okudu. **Sonuç: KRİTİK 0, YÜKSEK 0, ORTA 0 açık → kod kabul; gerçek cihaz kriterleri açık (T002-GC).**

Kanıt (GitHub `windows-latest`, ses cihazı YOK, PC-A/PC-B değil): CI 47725042409 (`d07e19d`) — yedi kapı yeşil; `sv-audio-io` 55 test (1 ignore: alt süreç kanaryası), `wasapi_device` 1 geçti / 2 ignore (gerçek cihaz ister), `loopback` 4 test; `loopback.exe` VC runtime'sız. Önceki koşu 47722650525 (ilk tur).

| ID | Önem | Bulgu | Karar | Durum |
|---|---|---|---|---|
| O1 | ORTA | Olay gelmezse cihaz kaybı algılanmıyor, thread sonsuza dek dönüyor; `WAIT_FAILED` zaman aşımı sayılıyor | `supervisor.rs`: zaman aşımında cihaz yoklama, art arda sınır → `DeviceLost`, `WAIT_FAILED` ayrı ve anında çıkış; sahte arka uçta arıza enjeksiyonuyla testli | Kapalı; artığı T002-Y3 |
| O2 | ORTA | `loopback` yanlış CLEAN verebilir (cihaz hataları, atılan örnekler, akmayan ses sayılmıyor) | `Verdict` sıkılaştırıldı; ısınma penceresi yalnız köprü atmalarını muaf tutar | Kapalı (son ek `38f8e8e`: yakalama karesi > 0 ve köprü yazımı şartı; CI 47725688983 yeşil, ayrıca incelenmedi) |
| O3 | ORTA | Gecikme ölçümü sınanmamış; ≤1 ms sapma | 30/60 ms sahte kablo testi (CI'da koşuyor), belirsizlik çıktıda. **`device_path` ≈ kablo + 1 periyot** (cihaz tamponu dahil) — kabul edilen tanım | Kapalı |
| D1 | DÜŞÜK | `wasapi` crate'i `log` ile cihaz adı/kimliği ve RT yolunda trace basıyor (arka uç yokken etkisiz) | `deny.toml`'da `tracing-log`, `env_logger` yasak; T013 log kanaryasına sahte cihaz adı eklenecek | Kapalı (kanarya T013) |
| D3–D6, D8, D9 | DÜŞÜK | Panikte Stop, yazma hatasında underrun, köprü MMCSS, manifest, belge, argüman/çıkış kodları | Düzeltildi | Kapalı |
| D2, D7 | DÜŞÜK | Zaman damgası halkada kayboluyor; açılışta ayrık thread | Ertelendi | Yukarıda |

Doğrulananlar: RT yolunda (WASAPI döngüsü, işlemciler, halka, dönüşüm, köprü) allocation/kilit/log bulunmadı; `assert_no_alloc` tüm cycle gövdesini sarıyor ve korumanın devrede olduğu alt süreç kanaryasıyla kanıtlı (sınır: release'te kapalı, COM/OS heap'ini görmez); unsafe yalnız FFI'da (COM, QPC, MMCSS, `WaitForSingleObject`), SAFETY gerekçeleri doğru; taşma sözleşmesi ve T001-Y1'in yakalama tarafı testli; cihaz adı/kimliği loglanmıyor, ses diske yazılmıyor. **Doğrulanamayan:** `wasapi_list_and_probe_without_opening` CI'da hangi daldan geçti (runner'da uç nokta yok).


## T004 — kimlik, davet, güvenli transport (2026-12-07)
Uygulama: `sv-implementer` (ayrı worktree; `ca5e45c`, `a11c4e7`, `7d3b17e`, `8c00c79`, `7045e05`, `cb55615`; ana dalda son birleştirme `323d998`). İnceleme: ayrı `sv-reviewer`, 2 tam tur + 1 dar tur (N-1/N-2); Linux'ta testleri kendi koştu (yüksüz 2 + yük altında 5 tur), CI loglarını kendi okudu. **Sonuç: KRİTİK 0, YÜKSEK 0, ORTA 0 açık (O7/O8 kapsam kararıyla ertelendi) → kod kabul; iki kriter doğrulanmadı (T004-FZ, T004-PC).**

Kanıt (GitHub `windows-latest`, PC-A/PC-B değil; sayılar tek koşu, ölçüm değil gösterge): CI 47741849440 (`323d998`) — yedi kapı + supply-chain yeşil. Önceki koşular 47737241132 ve 47738840948: el sıkışma seli (200 deneme, 20 adres) bellek tepe farkı ≈346 KB, CPU 78 ms (sınır 2 MiB / 1000 ms); sahte adresli sel altında meşru bağlantı en kötü 7,35 ms; sürekli yuva işgali altında meşru katılımcı 4,5–6,9 ms; TX gecikmesi (kuyruğa giriş → alıcı, yerel döngü, n=500) uyandırmasız p50 8,3 / p99 16,2 ms, uyandırmalı p50 0,30 / p99 0,37 ms.

| ID | Önem | Bulgu | Karar | Durum |
|---|---|---|---|---|
| N7 (plan) | YÜKSEK | İki yönlü davette çapraz bağlantı ile davet tüketimi | Davet kipinde bacak seçimi = tüm bacaklarda en küçük `leg_id` ([ADR-002 Ek B](adr/ADR-002-baglanti-ve-davet.md)); yerel döngü, bozulmuş ağ ve iki bacaklı davet testleriyle doğrulandı | **Kapalı** |
| N8 (plan) | ORTA | Role göre TLS kuralları; yanıt kodu | İki rolde sabitleme testli; yanıt kodu biçimi T001-O1 olarak T010'da | Kapalı (artığı T001-O1) |
| Y1, O1–O6 | YÜKSEK/ORTA | 1. tur: Auth öncesi DoS (durumsuz Retry, kova yalnız doğrulanmışa, önek başına sınır), hata ayrımı (`PeerKeyMismatch`/`RejectedByPeer`), bayat ses, bellek/CPU sınırının sayıyla sabitlenmesi | Düzeltildi (`8c00c79`); "5 hata daveti yakar" kuralı kaldırıldı ([SECURITY §4](SECURITY.md)) | Kapalı |
| O3 | ORTA | Bekleyen el sıkışma havuzu işgali | Dolu havuzda ≥500 ms yaşlı en eski bekleyen, başka önekten gelen lehine çıkarılır (`7045e05`) | Kapalı |
| N-1 | ORTA | Auth yuvaları (2) işgal edilebiliyor | Aynı çıkarma kuralı + davet kipinde 2 s Auth alt süresi; yuva Auth okununca bırakılır; yarım Auth daveti bağlayamaz (3. turda doğrulandı) | Kapalı; artığı T004-D1, D2 |
| N-2 | DÜŞÜK | Pompa durunca bayat ses | Referans >5 s öndeyse kuyruğun tamamı atılır; sarma testli | Kapalı (T001-Y1'in TX tarafı transportta kapandı; pipeline tarafı T005) |
| N-4 | — | Geliştirici `Cargo.lock`'u değiştirdi | Entegratör onayı: yalnız görev bağımlılıklarının kilit kayıtları | Onaylandı |
| O7, O8, D1–D10 | ORTA/DÜŞÜK | mDNS, quinn TRACE, artık riskler, kararsız test | Ertelendi | "Açık kalemler" |

Açık karar: TX uyandırma çağrısı (frame başına bir beklemesiz `unpark`) "sıcak yolda sistem çağrısı yok" kuralına dar istisna ister — **kullanıcı onayı bekliyor** ([ARCHITECTURE §2](ARCHITECTURE.md)); onaya kadar pipeline uyandırmayı çağırmaz.

**Doğrulanamayan:** hedef başına 1 saatlik fuzz (T004-FZ); paket yakalama (T004-PC); DPAPI gidiş-dönüşü yalnız CI runner'ında koştu, kullanıcı PC'sinde değil; `alpn_mismatch` kararsızlığının kök nedeni.

## T003 — codec, jitter buffer, resampler (2026-12-07)
Uygulama: `sv-implementer` (ilk çalışma `7eb31cd` — izin sistemi ajanın commit'ini reddettiği için **kullanıcının açık onayıyla entegratör commit etti**; düzeltmeler `0f164ef`, `feaef43`; ana dalda `43dc351`). İnceleme: her turda **ayrı** `sv-reviewer`, 3 tur; her biri Linux'ta testleri kendi koştu (yüksüz 2 + yük altında 5 tur), kendi benzetim düzeneğini kurdu, CI logunu kendi okudu. **Sonuç: KRİTİK 0, YÜKSEK 0, ORTA 0 açık → kod kabul; ölçülmeyenler T003-GK.**

Kanıt (GitHub `windows-latest`, PC-A/PC-B değil): CI 47796922055 (`43dc351`) yedi kapı + supply-chain yeşil; önceki 47789260165, 47793331674. Sayılar benzetimdir (sahte saat, sentetik sinyal), ölçüm değil: %5 kayıpta PLC oranı FEC kapalı %5,6 → Dayanıklı profil %2,2; kayıp frame'lerde SNR −0,3 → ≈10,5 dB.

| ID | Önem | Bulgu | Karar | Durum |
|---|---|---|---|---|
| 1.tur ORTA-1 | ORTA | Kayıp SILENCE paketi sonrası yeni konuşmanın ilk ~200 ms'i `Late` atılıyor | `heard_seq` (gerçekten çalınan son sıra): Idle'da taban oraya çekilir; zaman damgası sıçrayan yeni konuşma gizleme sürerken yakalanır (`0f164ef`). 3. turda gerileme yok | Kapalı; artığı T003-D4 |
| 2.tur ORTA-A | ORTA | 1. tur düzeltmesi kayıplı ağda gecikme sınırını gevşetti (%50 kayıpta 80 → 300 ms) | Atma kararı açıklığa göre, yalnız bekleyen > hedef iken (`feaef43`): %50'de 140 ms, %0'da değişmedi | Kapalı; artığı T003-D1 |
| DÜŞÜK-B | DÜŞÜK | Idle sonrası bayat tek paket çapa olup taze konuşmayı attırıyor | Oynatma başlamadan çapa taze pakete taşınır; testli | Kapalı |
| DÜŞÜK-1,2,3,5,C | DÜŞÜK | Kullanılmayan `thiserror`; no_alloc kanaryası yok; sayaç boş yuvaları sayıyor; matris FEC1+plp0 satırını ölçemiyor; belge fazla iddialı | Düzeltildi; kanaryalar Windows CI'da geçti | Kapalı |
| Süreç | — | Geliştirici crate `Cargo.toml` (dev-bağımlılık `assert_no_alloc`, `thiserror` kaldırma) ve `Cargo.lock` değiştirdi | Entegratör onayı (yeni bağımlılık yok) | Onaylandı |

Doğrulananlar: sıcak yolda (encode/decode/FEC/PLC, jitter push/pop, resample/limiter) Rust tarafında 0 allocation, koruma alt süreç kanaryasıyla kanıtlı; bozuk/rastgele girdide panik ve sınırsız bellek yok (2 milyon işlemlik fuzz); aynı sıra uzayında çalınmış ses yeniden çalınmıyor (399 tohum); Opus kaynağı paketle gelen libopus, derleme zamanı indirme yok.

## T005 — pipeline ve yerel QUIC loopback (2026-12-07)
Uygulama: `sv-implementer` (ilk çalışma `05f898f`, ana dalda `21f141a`; 1. düzeltme turu ana dalda `2219c82`; 2. düzeltme turu ana dalda `1873391`). İnceleme: her turda **ayrı** `sv-reviewer`, 3 tur; her biri kapıları Linux'ta kendi koştu, kendi senaryolarını kopya ağaçlarda yazdı, Windows CI logunu kendi okudu. **Sonuç (3. tur): KRİTİK 0, YÜKSEK 0, ORTA 0 açık → kod kabul; gerçek cihaz kriterleri T005-GC.** 3. inceleme başarısız olsaydı blocker ilan edilecekti; gerek kalmadı.

Kanıt (GitHub `windows-latest`, ses cihazı yok, PC-A/PC-B değil): CI 47841355217 (`1873391`) yedi kapı + supply-chain yeşil; `call --local --backend fake --secs 10 --expect-clean` 2/2 CLEAN; MMCSS TX ve RX "Registered (Pro Audio)". Önceki koşular 47814378670, 47826487667. 3. incelemecinin Linux koşuları: `cargo test -p sv-engine -p sv-tools` 10/10 tur (8'i nproc×3 yük altında), tur başına 92 test; `call … --expect-clean` release 6/6 CLEAN. `cargo deny`/`cargo audit` yalnız Windows CI'da koştu.

Sayılar benzetimdir (sahte cihaz, gerçek donanım değil): uçtan uca p50 137,7 ms (30 ms sahte kablo dahil; pipeline ≈107 ms); tel ≈95 kbps (tahminden +%5,6); `RxCore::produce` medyanı release'de sinüs 36,9–38,2 µs, sayısal sessizlik 29,2–31,6 µs (süpürmesiz kopyada 674–690 µs).

| ID | Önem | Bulgu | Karar | Durum |
|---|---|---|---|---|
| 1.tur B1 | engelleyici | Susturma, PTT kuyruğu/ön-kayıt üzerinden sızıyordu | Kural: "mute/deafen etkinken yakalanan hiçbir örnek gönderilmez"; gizlilik testleri (Windows'ta 10 test geçti) | Kapalı |
| 1.tur B2 | engelleyici | `quinn_udp` WARN düzeyinde eş IP'sini logluyordu | Üçüncü taraf log hedefleri varsayılan kapalı, `quinn_udp` hep kapalı; `log_canary` | Kapalı (T004-O8 de kapandı) |
| 1.tur diğer | — | 1. turun kalan bulguları (toplam 10 bulgu) | 2. incelemede 10 bulgudan 8'i kapalı bulundu; kalanlar ve yeni bulgular T005-N olarak izlendi | Kapalı |
| T005-N1 | ORTA | Sayısal sessizlikte RX ≈35× yavaşlıyordu (denormal) | `flush_denormals` (\|x\|<1e-20→0; unsafe/MXCSR yok); test süpürmesiz kopyada kalıyor (dişi var) | Kapalı; Windows oranı T005-D5 |
| T005-N2 | ORTA | Render yeniden açılınca AEC referans okuyucusu TX'e yeniden verilmiyordu | `reopen` → `dirty.tx_chain`; restart/reopen iki sırada da testli | Kapalı |
| T005-N3 | DÜŞÜK | Gecikmeli aşamada susturma sızıntısı kuşkusu | 3. tur içerik denetimi (3,7 kHz işaret, 10/40/100 ms × 5 susturma süresi): susturma sırasındaki ses 0 ms | Kapalı; artığı T005-D7 |
| T005-N4 | DÜŞÜK→gerçek sızıntı | Yakalama takılması + susturma açma | İlk birikimi atma + 5 ms tutma; anlatılan yol kapandı | Kısmen; artığı **T005-D1** |
| T005-N5 | DÜŞÜK | `confirmed` yanlış true verebilir mi | Sayaç şeması (Release/Acquire sırası) doğrulandı; yanlış true üretilemedi | Kapalı; kenar durum T005-D4 |
| T005-N6 | DÜŞÜK | Başlangıç durumu kapalı-güvenli değil | `MediaStart` + `Controller::start_pipeline` | Kapalı; açık uçlar T005-D2 |
| T005-N7 | DÜŞÜK | Frame süresi şeridi dalgalanan eşte çırpınıyor | 200 ms en kısa bekleme | Kapalı; bedeli T005-D6 |
| T005-N8 | DÜŞÜK | Log izin listesi önek eşleşmesi gevşek | `LogFilter` tam ad ya da `ad::` öneki | Kapalı |
| T005-N9, N10 | DÜŞÜK | CI `call` adımı kararsız; MMCSS sonucu logda yok | "3 denemede en az 2 CLEAN"; ayrı `mmcss --nocapture` adımı | Kapalı |
| T005-N11 | DÜŞÜK | TX kuyruk politikası iki yerde tanımlı | `PipelineConfig::for_transport` + bağlamada `check_transport` | Kapalı |
| Süreç | — | Geliştirici `.github/workflows/ci.yml`, `sv-jitter/src/drift.rs` (yalnız yorum), crate `Cargo.toml`/`Cargo.lock` değiştirdi | Entegratör onayı (devir ekleri + N9/N10 gereği; yeni dış bağımlılık yok) | Onaylandı |

Doğrulananlar: sıcak yolda 0 allocation (`AllocDisabler`'lı testler, alt süreç kanaryası); RX yalnız render uyandırmasıyla sürülür, serbest zamanlayıcı yok; pipeline thread'i panikte yeniden başlar; eklenen satırlarda yeni `unsafe` yok, kütüphanede `unwrap`/`expect`/`panic!` yok; kendi 13 log çağrımızın hiçbiri adres/anahtar/davet içermiyor.

Sonraki görevlere taşınan bağlayıcı maddeler ilgili görev dosyalarının "Devir ekleri" bölümlerinde: T006 (D1, D2, D4, D5, T005-SC belge düzeltmeleri, `check_transport`), T008 (zincir girişinde `flush_denormals`, doğru `latency_samples()`, susturulmuşken kararlılık), T009 (frame süresi değişim aralığı), T011 (reopen sırasında susturma açma testi, `Controller::set_ptt_gate`).

## T006 — oturum, eşleşme, asgari arayüz (2026-12-07)
Uygulama: `sv-implementer` (ilk çalışma ana dalda `a510a5b`; 1. düzeltme turu `afceb3e`; 2. düzeltme turu `411be85`). İnceleme: her turda **ayrı** `sv-reviewer`, 3 tur. **Sonuç (3. tur): KRİTİK 0, YÜKSEK 0 açık → kod kabul.** Açık ORTA: yalnız T006-O3 (kullanıcı kararı). İki-PC kriterleri T006-GC.

Kanıt (GitHub `windows-latest`, Windows Server 2025, ses cihazı yok, PC-A/PC-B değil): CI 47877745272 (`411be85`) 31 adım + supply-chain yeşil; `sefavoice.exe` 17 942 016 bayt, yalnız sistem DLL'leri (VC/UCRT yok); session_fsm 31, session_quic 6, privacy 13; pano testi gerçekten koştu ("üç hariç tutma biçimi + DWORD 0 + metin doğrulandı"); `call --expect-clean` 2/2 CLEAN; MMCSS Registered. Önceki koşular: 47855410391 (yeşil), 47869830194 (**kırmızı**: `sv-app` clippy `dead_code` — 2. tur YÜKSEK-1).

| ID | Önem | Bulgu | Karar | Durum |
|---|---|---|---|---|
| 1.tur ORTA-1 | ORTA | Eşzamanlı eşleşmiş aramada görüşme düşüyor (incelemeci: 20 turda 5 yakınsama) | Tüm yollarda küçük anahtar hemen arar, büyük 3 s bekler; tek arama; geç bacak `DuplicateLeg` (`c76d9d6`). 2. incelemeci gerçek QUIC + gecikme/kara delik vekiliyle 135 turda 0 hata | Kapalı; artığı T006-D1 |
| 1.tur ORTA-2 | ORTA | "Davet kullanılmış" iletisine gerçek akışta ulaşılamıyor | Yerel süre denetimi geçmişken eş reddi için ayrı, uyarıcı metin; e2e testte birebir | Kapalı |
| 1.tur ORTA-3 | ORTA | Yeniden başlatmadan sonra adres elle giriliyor | Kullanıcı kararı | **Açık: T006-O3** |
| 1.tur ORTA-4 | ORTA | Oda kapanınca pano siliniyordu (ADR-002 / S-08 ile çelişki) | Davranış kaldırıldı | Kapalı |
| 1.tur ORTA-5 | ORTA | Pano hariç tutma biçimleri hiçbir testte koşmuyordu | `cfg(windows)` testi + CI `--nocapture` adımı; yalnız mesaj alan sahip pencere | Kapalı |
| 1.tur ORTA-6 | ORTA | Onay ekranında yerel onaydan sonra çıkış yok | Her zaman "Kapat"; 120 s geçici durum zaman aşımı (sahte saatle testli) | Kapalı |
| 1.tur DÜŞÜK-1,3,4,5,6,8,9 | DÜŞÜK | Paylaşılan kesim; `attach` denetimi; exporter bağlaması testi; tek taraflı sabitleme; adres önbelleği/IP uyarısı; SAS liste eşitliği; sınırsız kanallar | Düzeltildi/testlendi; tek taraflı sabitleme [SECURITY §5](SECURITY.md) | Kapalı |
| 2.tur YÜKSEK-1 | YÜKSEK | Windows CI kırmızı: `ClipboardError::Unsupported` Windows'ta ölü kod (Linux kapısı `sv-app`'i dışarıda bıraktığı için görülmedi) | `#[cfg(not(windows))]` (`9f7726e`); CI 47877745272 yeşil | Kapalı |
| 2.tur DÜŞÜK-A,B,G | DÜŞÜK | Reddedilen SAS onayı "gönderildi" görünüyor; eski SAS istemi kalabilir; pano tamponu yeniden ayırma | Düzeltildi; 3. tur yarış analizi: geçerli istem silinmiyor | Kapalı; artıklar T006-D3, D4 |
| 2.tur DÜŞÜK-C,D,E,F | DÜŞÜK | Çapraz bacak artıkları; 120 s zaman aşımı tek taraflı sabitlemeyi tetikleyebilir | E: SECURITY notu; diğerleri T010 | T006-D1 |
| Süreç | — | `sv-engine`'e `sv-secrets`/`tokio`, `sv-app`'e `sv-audio-io` ve `windows` özellikleri; `ci.yml` iki adım (denormal, pano) | Entegratör onayı (yeni dış paket yok) | Onaylandı |

Doğrulananlar: SAS kendi kripto tasarımı değil (TLS exporter, ayrı etiket, 4 kelime × 11 bit = 44 bit); sabitleme yalnız çift onayla (incelemeci koşulu silince 4 test kaldı); onaysız kapanış/ret/zaman aşımında depo değişmiyor; geçici eşe yeniden bağlanma yok; log ve `Debug` çıktılarında davet/SAS/IP/anahtar yok; yakalama sıcak yoluna yalnız atomik okuma eklendi; UI motorla yalnız kanal/atomik üzerinden konuşuyor, dolu kuyrukta bloklamıyor.

## T007 hazırlık — elle dış adres ve eş adresi saklama (2026-12-12)
Uygulama: `sv-implementer` (`2ef1f6a` elle dış adres; `c5cfbb1` T006-O3 adres saklama; `d82d17c` fuzz hedefi). İnceleme: ayrı `sv-reviewer`, 1 tur, aralık `73a5089..d82d17c` (ilk inceleme kullanıcı isteğiyle yarıda durdurulmuştu; baştan yapıldı). **Sonuç: A (elle dış adres) KABUL; B (adres saklama) KABUL. A/B içinde KRİTİK 0, YÜKSEK 0.** T007'nin kendisi kabul edilmedi (iki-PC koşuları yok).

Çalıştırılanlar (incelemeci, Linux bulut kabı; `sv-app`/`sv-platform` hariç): fmt 0, clippy 0, 452 test × 4 tur (2'si yük altında) geçti; `cargo deny --offline` bans/licenses/sources ok; 16 mutasyon (11 öldü; 3 eşdeğer; 2 test boşluğu: M13, M17); `secrets_record` fuzz hedefi 300 s, çökme yok. Windows: CI 47918302722 **build işi yeşil** (461 test; `call --expect-clean` 2/2 CLEAN), **supply-chain işi KIRMIZI**.

| Bulgu | Önem | Özet | Karar |
|---|---|---|---|
| CI supply-chain | YÜKSEK (kapı; A/B dışı) | `cargo deny`: `serde 1.0.229`, `serde_core`, `serde_derive` 2026-12-07'den sonra yanked | Bakım turu T007H-B; yeşil koşu olmadan yeni paket önerilmez |
| ORTA-1 | ORTA | Sürüm geri dönüşü belgesiz | T007H-O1 (belge yazıldı) |
| ORTA-2 | ORTA | Fuzz README `-max_len` 128 v2'yi (171 B) dışlıyor; `gen_seeds` v1 tohumlarının üzerine v2 yazar | T007H-B |
| ORTA-3 | ORTA | Gelen NAT kaynak adresi liste başına | T007H-O3 → T010 |
| DÜŞÜK-1 | DÜŞÜK | Anahtar uyuşmazlığında diğer saklı adresler denenmiyor | T007H-D1 → T010 |
| DÜŞÜK-2 | DÜŞÜK | Test boşlukları M13 (`invite_addrs.clear()`), M17 (20 s bütçe) | T007H-B |
| DÜŞÜK-3 | DÜŞÜK | IPv6 kabul ama uç nokta IPv4 | T007H-D3 → T010 |
| DÜŞÜK-4 | DÜŞÜK | Sıralı aday denemesi | T007H-D4 → T010 |
| DÜŞÜK-5 | DÜŞÜK | `set_invite_extra_candidates_unchecked` `pub` | T007H-B |
| DÜŞÜK-6 | DÜŞÜK | IPv4-eşlemeli adres tekilleştirilmiyor | T007H-D3 → T010 |
| DÜŞÜK-7 | DÜŞÜK | `probe-stun.yml` depoda | T007H-D7 → T010 |

**Bakım turu (T007H-B) incelemesi (2026-12-12):** ayrı `sv-reviewer`, aralık `37fbb6b..d1e124c` → **KABUL**, DÜŞÜK 3 (T007H-B-D1). İncelemeci (Linux): `Cargo.lock` yalnız serde üçlüsü; `cargo deny --locked check` ve `cargo audit` çıkış 0; `gen_seeds` çıktısı depodaki tohumlarla bayt bayt aynı; iki yeni testin dişi var (M13 üç dalda, M17 30,0 s ile kaldı); bütçe testi yük altında 6/6 (20,00–20,01 s); 454 test geçti. Windows: CI 48968632611 build ve supply-chain **yeşil** (incelemeci Windows koşmadı; kanıt CI'dır).

## T010 — NAT geçişi, iki yönlü davet, STUN, yeniden bağlanma (2026-12-12)
Uygulama: `sv-implementer` (`a49b497`, birleştirme `60a6e8f`; geliştirici commit atmadı, entegratör çalışma ağacını tek commit olarak kaydetti). **1. inceleme (ayrı `sv-reviewer`, aralık `8a09de1..60a6e8f`): FIX_REQUIRED — KRİTİK 0, YÜKSEK 0, ORTA 3, DÜŞÜK 11.**

İncelemecinin çalıştırdıkları (Linux bulut kabı, 4 vCPU; `sv-app`/`sv-platform` hariç): fmt 0; clippy 0; workspace testleri 3 tur (1'i yük altında) çıkış 0 (session_fsm 52, session_quic 10, two_way 11, nat_sim 4); gerçek QUIC yakınsama testleri 10/10 yüksüz + 5/5 yük altında (koşu başına 8 vekilli tur); `cargo deny`/`cargo audit` 0; fuzz `response_code` ve `stun_response` 150'şer s, çökme yok; 23 mutasyon → 19 öldü (yaşayan: M2, M16, M18, M20-zararsız). Windows: CI 48973393560 (`60a6e8f`) build + supply-chain **yeşil** (sv-app clippy dahil). Gerçek ağ/iki-PC/paket yakalama: ÇALIŞTIRILMADI.

Doğrulanan olumlular: yanıt kodu MAC'i etiket+majör+host anahtarı+sürüm+oturum+katılımcı anahtarı+adayları bağlıyor (sabit zamanlı doğrulama); yanıt başka davete taşınamıyor; etkin eş yerinden edilemiyor; SAS'tan önce sabitleme yok; STUN tüm yollarda çift kapılı, varsayılan kapalı, kalıcı değil; yeni log/`Debug` çıktılarında adres/kod/sunucu adı yok; 60 s penceresi duruyor.

| Bulgu | Önem | Özet | Karar |
|---|---|---|---|
| ORTA-1 | ORTA | Karışık sürüm: T010 öncesi eş `KeepLeg` göndermez → yeni (büyük anahtarlı) taraf 60 s bağla-kapat döngüsüne girer; yetenek biti/sürüm notu yok | 1. düzeltme turu |
| ORTA-2 | ORTA | T007H-O3, D1, D4 kapanmamış, bildirilmemiş | 1. düzeltme turu |
| ORTA-3 | ORTA | Kriter teslimleri yok: ağ matrisi, paket yakalama, çift CGNAT yolu, relay notu | Belge: entegratör ([ADR-002 Ek B](adr/ADR-002-baglanti-ve-davet.md)); elle olanlar **T010-GC** |
| DÜŞÜK-1 | DÜŞÜK | STUN sorgusu sürerken RX yolunda paket başına `Mutex` (≈3,5 s, görüşme yokken) | 1. düzeltme turu |
| DÜŞÜK-2 | DÜŞÜK | Eşzamanlı iki STUN sorgusunda bekleyici yarışı | 1. düzeltme turu |
| DÜŞÜK-3 | DÜŞÜK | STUN sonucu geri döngü/özel adresi kabul ediyor (M18 yaşadı) | 1. düzeltme turu |
| DÜŞÜK-4 | DÜŞÜK | Test boşlukları: TLS düzeyi `expected_joiner` (M2), MAC'te host anahtarı (M16) | 1. düzeltme turu |
| DÜŞÜK-5/6 | DÜŞÜK | UI metninde fazla boşluk; olmayan dosyaya yorum atfı | 1. düzeltme turu |
| DÜŞÜK-7 | DÜŞÜK | `CancelDials` davet/yanıt üretimi görevlerini de iptal eder (kuramsal) | 1. düzeltme turu (ucuzsa) |
| DÜŞÜK-8 | DÜŞÜK | Davet kipinde karar veren ilk gelen bacağı seçiyor (Ek A "en küçük `leg_id`" metninden sapma; bağlayıcı olan `KeepLeg`, yakınsama doğru) | Kabul; ADR-002 Ek B notu |
| DÜŞÜK-9 | DÜŞÜK | Yeniden eşleşmede `Pinned`, `InviteHost`'u gölgeler; host→katılımcı araması `AUTH_TIMEOUT`'a kadar asılı | 1. düzeltme turu (ucuzsa) |
| DÜŞÜK-10 | DÜŞÜK | Katılımcı davet süresince (5 dk, ≤8 s geri çekilme) yeniden arar | Kabul (sınırlı); belgelendi |
| DÜŞÜK-11 | DÜŞÜK | Gelen aday güncellemesi özel (RFC1918) adresleri kabul eder — yalnız sabitlenmiş eşten, hız sınırlı | Kabul: aynı LAN'a dönüş senaryosu için gerekli; SECURITY §6 notu |

Ertelenenler (bu tur dışı, gerekçeli): çift yığın (IPv6) soket — `socket2` bağımlılığı ister, M1'den sonra karar (T010-D-IPv6); davet beklerken NAT canlı tutma — yanıt kodu akışında delik iki taraf aynı anda aramaya başlayınca açıldığı için gerekmiyor, gerçek ağ sonucuna göre yeniden bakılır; UPnP (T010-U, kullanıcı kararı); öğrenilen adayların kalıcı saklanması.

**1. düzeltme turu:** `48f3f8c` (birleştirme `cc4d58d`). **2. inceleme (ayrı `sv-reviewer`, aralık `60a6e8f..cc4d58d`): ACCEPT — KRİTİK 0, YÜKSEK 0, ORTA 1 (test boşluğu, T010-O-A), DÜŞÜK 6 (T010-D-A…F).** 1. turun düzeltilecek bulgularının tümü kapandı (çoğu dişli testle; DÜŞÜK-7 testsiz).

İncelemecinin çalıştırdıkları (Linux bulut kabı, 4 vCPU): fmt 0; clippy 0; workspace testleri 3 tur (1 yük altında) çıkış 0 (session_fsm 57, session_quic 11, two_way 14, nat_sim 4, sv-net lib 76); `session_quic` 10/10 (5 yük altında); deny/audit 0; fuzz `stun_response` 131 s ve `response_code` 131 s çökme yok; 19 mutant (10 öldü, `orta1_peer` 3/5; yaşayanlar yukarıdaki kalemlerde). Kendi deneyleri (scratch, gerçek QUIC + gecikmeli vekil): paralel aramalı davet eşleşmesi yeni host 28/28, eski-sürüm benzetimi host 52/52 tutarlı (aynı SAS, çift onay, tek etkin bacak); iki yeni uç çok adresli eşzamanlı arama 20/20 kararlı; karışık sürümde 80 turda 3 kısa (≈0,4 s) yeniden bağlanma. Eski ayrıştırıcı (`8a09de1`) bilinmeyen yetenek bitini reddetmiyor (kod okuması + mevcut test). Windows: CI 48978031139 (`cc4d58d`) build + supply-chain **yeşil** (session_quic 11, two_way 14; sv-app clippy dahil). Gerçek ağ, iki PC, paket yakalama, gerçek STUN sunucusu: **ÇALIŞTIRILMADI** (T010-GC).

**Karar (entegratör, 2026-12-12): T010 ACCEPTED (kısmi).** Kritik/yüksek açık yok; tek ORTA bir test boşluğu ve hemen bakım turunda (T010-B) kapatılıyor; elle kriterler T010-GC. UPnP ve çift yığın soket gerekçeli ertelendi.

**Bakım turu T010-B (2026-12-12):** `e859c69` (birleştirme `22d3103`). Dar inceleme (ayrı `sv-reviewer`, aralık `8a43995..22d3103`): **FIX_REQUIRED — KRİTİK 0, YÜKSEK 0, ORTA 1, DÜŞÜK 3.** İncelemeci (Linux): fmt/clippy 0; 529 test × 2 tur (1 yük altında); `session_quic` 8/8 (4 yük altında, 13 test); release test derlemesi 0 uyarı; deny/audit 0; 13 mutasyon. Windows CI 48986270357 (`22d3103`) build + supply-chain yeşil. T010-O-A kapandı (iki gerçek QUIC testi `KEEP_LEG` kapatılınca kalıyor); T010-D-A, C, F kapandı.

| Bulgu | Önem | Özet | Karar |
|---|---|---|---|
| B-ORTA-1 | ORTA | Gerileme: eş değişince (yeni anahtarla sabitleme) bellekteki elenmiş adres listesi temizlenmiyor → yeniden başlatılana dek bu taraf eşin gerçek adresini aramıyor (eş bizi ararsa bağlanır). Scratch sondasıyla üretildi; `8a43995`'te yok | Düzeltme turu (sürüyor) |
| B-DÜŞÜK-1 | DÜŞÜK | Tüm adresler elendikten sonra "Ara" arama yapmıyor, açıklamıyor (gerileme değil) | Düzeltme turu: kullanıcı "Ara" deyince liste temizlenir |
| B-DÜŞÜK-2 | DÜŞÜK | Temizleme kolları ve 16 sınırı testsiz | Düzeltme turu |
| B-DÜŞÜK-3 | DÜŞÜK | Üçüncü yakınsama testinde sayaç iddiası yok; gerçek QUIC eleme testi yalnız sayaçla dişli | Düzeltme turu |

Gözlem (kusur değil): eski sürüm eşle, yeni taraf küçük anahtarlı olup önce ararsa ilk bağlantı ≈1 s sürer (eş henüz dinlemiyor; QUIC Initial yeniden gönderimi). Yalnız karışık sürümde.

**T010-B düzeltmesi (2026-12-12):** `d866a9d` (birleştirme `dbb09d6`). Dar inceleme (ayrı `sv-reviewer`, aralık `30a5e35..dbb09d6`): **KABUL — KRİTİK 0, YÜKSEK 0, ORTA 0, DÜŞÜK 2 (T010-B-D1).** İncelemeci (Linux): 12 mutasyonun 12'si öldü (`KEEP_LEG` kapatılınca üç gerçek QUIC testi de kalıyor); "Ara"ya 5 kez art arda basma sondası: basış başına tek arama turu, otomatik yeniden deneme yok; 534 test × 2 tur (1 yük altında); `session_quic` 8/8 (4 yük altında); fmt/clippy/deny/audit 0; release test derlemesi uyarısız. Windows CI 48989920013 (`dbb09d6`) build + supply-chain **yeşil**. B-ORTA-1, B-DÜŞÜK-1…3 kapandı.

## T008 kademe A — klasik gürültü azaltma zinciri (2026-12-12)
Uygulama: `sv-implementer` (`f32abd7`, birleştirme `162e881`). **1. inceleme (ayrı `sv-reviewer`, aralık `e8555e5..162e881`): FIX_REQUIRED — KRİTİK 0, YÜKSEK 1, ORTA 1, DÜŞÜK 9.**

İncelemecinin çalıştırdıkları (Linux bulut kabı, Xeon 2,3 GHz 4 vCPU; sinyaller **sentetik**): fmt/clippy 0; 564 test × 3 tur (1 yük altında); deny (çevrim içi)/audit 0; `call --ns hafif --expect-clean` 3/3 CLEAN, `--ns ham` 3/3; `dsp_eval` sayıları geliştiricinin tablosuyla uyumlu (gürültü azalması sonora 9,8/12,1 dB beyaz/pembe, nnnoiseless 14,5/13,7; gecikme 336/334 ve 479/480 örnek; blok süresi p99 ≈57–60 µs); 20 mutasyon (17 öldü, 1 eşdeğer, 2 yaşadı). Windows: CI 49013370960 (`162e881`) build + supply-chain **yeşil** — `sv-app` ilk kez orada derlendi/lint'lendi. Gerçek cihazda dinleme/süre: ÇALIŞTIRILMADI (T008-GC).

| Bulgu | Önem | Özet | Karar |
|---|---|---|---|
| F1 | YÜKSEK | `nnnoiseless`, zincir bir thread'de kurulup başka thread'de işlenince RT thread'inde allocation yapıyor (easyfft thread-local; `new()` içindeki ısınma yalnız kuran thread'i ısıtır). Sonda ile üretildi. Ürün varsayılanı (sonora) etkilenmiyor; ama motor "RT-güvenli" diye belgelenmişti | 1. düzeltme turu: ürün derlemesinden çıkar (yalnız değerlendirme özelliğiyle), thread'ler arası `assert_no_alloc` testi. ADR-005 Ek A'daki "init'te bir frame ısıt" notu da aynı biçimde yanlış → Ek C |
| F2 | ORTA | Çok büyük sonlu girdi (≥~1e12) nnnoiseless/easyfft'te tanımsız davranışa ulaşıyor (`unwrap_unchecked`); sonora dayanıyor | 1. düzeltme turu: girişte kırpma (±8) + test |
| F3 | DÜŞÜK | Kopyalanan WebRTC HPF katsayılarında atıf var ama BSD-3 bildirim metni yok | 1. düzeltme turu: `licenses/third-party/` |
| F4 | DÜŞÜK | Kısa susturmadan sonra, susturma **öncesi** sesin zayıflamış kuyruğu (HPF/NS çınlaması, ≈100 ms, +24 ms'de −35 dB) gönderilir. Susturulmuşken yakalanan ses sızmıyor (kural sağlanıyor); `tx.rs:40` yorumu davranıştan güçlü | Kabul (kural ihlali değil) + yorum düzeltmesi |
| F5 | DÜŞÜK | Yeni gizlilik testleri pipeline'ın susturmada sıfır doldurmasının kaldırılmasını yakalamıyor (yalnız T005 testi yakalıyor) | 1. düzeltme turu: bit-düzeyinde test |
| F6 | DÜŞÜK | AGC2 sessiz odada arka planı ≈+18–20 dB yükseltir (ör. −63 → −44…−49 dBFS); pompalama testi tek gürültü düzeyinde | 1. düzeltme turu: testler; dinleme maddesi T008-GC; azami kazanç kararı dinlemeden sonra |
| F7 | DÜŞÜK | `dsp_eval` SI-SDR'si HPF faz yanıtına baskın (Hafif, Ham'dan düşük çıkıyor) | 1. düzeltme turu |
| F8 | DÜŞÜK | `Ham` kip de zincirden geçer, ≈7 ms sabit gecikme | **Kabul**: kip değişiminde tık ve zaman kayması olmaması tercih edildi; `Ham` varsayılan değil. ADR-005 Ek C |
| F9 | DÜŞÜK | `call --ns ham` "zincir yok" demek, uygulamadaki `Ham` kip değil | 1. düzeltme turu: `none|raw|light` + CI adımı |
| F10 | DÜŞÜK | Kip için iki doğruluk kaynağı (`DspControl` atomiği ↔ denetleyicinin `ns_mode`'u) | T012'ye ertelendi |
| F11 | DÜŞÜK | `Moded::clear()` motor durumunu boşaltmıyor | 1. düzeltme turu: belgeleme |

**1. düzeltme turu:** birleştirme `5fb5fe3`. **2. inceleme (ayrı `sv-reviewer`, aralık `55017b6..5fb5fe3`): ACCEPT — KRİTİK 0, YÜKSEK 0, ORTA 0, DÜŞÜK 6 (T008A-D1…6).** F1, F2, F3, F4 (yorum), F5, F6 (test), F9, F11 kapandı; F7 kısmen (T008A-D2).

İncelemecinin çalıştırdıkları (Linux bulut kabı, 4 vCPU; sentetik): fmt/clippy 0 (özellikli ve özelliksiz); 570 test × 3 tur (1 yük altında); deny (çevrim içi)/audit 0; `call --ns none|raw|light --expect-clean` 9/9 CLEAN; `dsp_eval` özellikli/özelliksiz; kendi 3-thread'li `assert_no_alloc` sondası sonora için temiz; nnnoiseless ürün grafiğinde ve Linux release ikililerinde yok (`cargo tree` boş, `strings` 0); lisans dosyası kaynakla bayt bayt aynı; ±8 kırpma +18 dBFS altındaki sinyale dokunmuyor; 13 mutasyon. Windows: CI 49018963148 (`5fb5fe3`) build + supply-chain **yeşil**; yeni `--ns light` adımı koştu, 2/2 CLEAN, `deadline_miss=0`. Windows ikilileri ayrıca incelenmedi. Gerçek cihaz: ÇALIŞTIRILMADI (T008-GC).

**Karar (entegratör, 2026-12-12): T008 kademe A ACCEPTED (kısmi).** Kademe B (AI bake-off, AEC, dinleme) M1'den sonra.

## T009 — uyarlamalı ağ (2026-12-12)
Uygulama: `sv-implementer` (`6f8259d`, birleştirme `facb0a6`); bağlama adımı T009-W (birleştirme `f1dfd9d`: `ChainFactories` jitter/adapt alanları, `call --adapt`, 2,5 s rapor tazelik penceresi). **1. inceleme (ayrı `sv-reviewer`, aralık `ad7babf..facb0a6`): FIX_REQUIRED — KRİTİK 0, YÜKSEK 0, ORTA 4, DÜŞÜK 4.**

İncelemecinin çalıştırdıkları (Linux bulut kabı, 4 vCPU; **benzetim**, gerçek ağ değil): fmt/clippy 0; 600 test (2. tur 4 çekirdek yük altında, T011 dahil 629); deny (çevrim içi)/audit 0; matris ve denetleyici testleri 11/11; sv-jitter 3 tur aynı çıktı (tohum sabit); 27 mutasyon (20 öldü, 7 yaşadı). Windows/gerçek ağ/dinleme: ÇALIŞTIRILMADI (T009-GC). Spike sonuçları (neteq, DRED) depoda değil; incelemeci doğrulayamadı.

| Bulgu | Önem | Özet | Karar |
|---|---|---|---|
| O1 | ORTA | Eski eş raporu her saniye yeniden kullanılıyor; rapor kesilirse hız 32 kbps'te takılı kalır | T009-W'de 2,5 s tazelik penceresiyle giderildi; 1. düzeltme turunda matrisin aynı kuralı modellemesi |
| O2 | ORTA | "Sabit kip = T003 davranışı" yalnız varsayılan değerlerde doğru (`FixedPolicy(100,60)` esnetme yapıyor) | 1. düzeltme turu: esnetme açık tercih, `FixedPolicy` asla |
| O3 | ORTA | Kabul kriteri 3 (5 s içinde toparlanma) uzun darboğazdan sonra sağlanmıyor (30 s) | **Entegratör kararı (plan sapması):** kriter "≈30 s'den kısa bozulmadan sonra ≤5 s; uzun darboğazdan sonra ≤ `up_hold_max_ms` + 3 s" olarak değişti; üst sınır 30 → 16 s; başarılı yoklama beklemeyi yarılar. Gerekçe: öncelik sırası (oyun pingi/gecikme > dayanıklılık); sık yoklama kalıcı darboğazda 100–250 ms kuyruk sıçraması üretir. Asıl değer T009-GC'de gerçek ağda ayarlanır |
| O4 | ORTA | Tıkanıklık bittikten sonra jitter hedefi ≈40 s boyunca ≈+160 ms kalıyor | 1. düzeltme turu: farka orantılı hızlı küçültme |
| D1–D4 | DÜŞÜK | Test boşlukları (bekleme süresi, 48 kbps ara basamak, esnetme kredisi, plp); esnetme artefaktı ölçülmüyor; kayma belgesindeki ±10 ms iddiası yalnız düşük jitter'da doğru; TX yeniden başlarsa parametre komutu kaybolabilir | 1. düzeltme turu |

## T011 — Windows platformu (2026-12-12)
Uygulama: `sv-implementer` (birleştirme `636f7f7`). **1. inceleme (ayrı `sv-reviewer`, aralık `facb0a6..636f7f7`): FIX_REQUIRED — KRİTİK 0, YÜKSEK 1, ORTA 3, DÜŞÜK 7.**

İncelemecinin çalıştırdıkları (Linux bulut kabı): fmt/clippy 0; 658 test × 2; yeni testler 3× + 3× yük altında; `sv-platform`/`sv-audio-io` msvc hedefi için clippy (yalnız tür denetimi); deny (çevrim içi)/audit 0; 47 mutasyon (43 öldü, 1 eşdeğer, 4 gerçek boşluk). Windows CI 49031130590 (`636f7f7`) build + supply-chain **yeşil** (CI'da 667 test); **hiçbir test Win32 kabuğunu (pencere, Raw Input, kanal, tray) çalıştırmıyor**. Gerçek donanım/oyun: ÇALIŞTIRILMADI (T011-GC).

| Bulgu | Önem | Özet | Karar |
|---|---|---|---|
| Y1 | YÜKSEK | PTT basılıyken yükseltilmiş pencereye ya da güvenli masaüstüne (UAC) geçilirse bırakma olayı gelmez; mikrofon açık kalır | 1. düzeltme turu: `InputLost` + masaüstü değişimi kancası + basılı tutma bekçisi; her girdi kaybı kapalı kapıyla biter |
| O1 | ORTA | Tray simgesi oluşturulamasa da pencere gizlenebiliyor | 1. düzeltme turu |
| O2 | ORTA | İkinci örneğin kanal istemcisi kimliğe bürünmeyi sınırlamıyor; adı her yerel kullanıcı önceden alabilir | 1. düzeltme turu (`SECURITY_IDENTIFICATION`) |
| O3 | ORTA | Taşınabilir kip `secrets.bin`'i de exe klasörüne taşıyor (devralınan ACL) | **Entegratör kararı:** sırlar her zaman `%APPDATA%\SefaVoice` altında; taşınabilir kip yalnız sır içermeyen dosyaları taşır ([SECURITY §2](SECURITY.md)) |
| D1–D7 | DÜŞÜK | Kapanış sırası; çıkışta kanal thread'i takılabilir; oturum thread'i ölürse 10 ms'lik döngü; Raw Input/winit sıra bağımlılığı; öne getirmede sahte Alt; yeniden eşitleme boşlukları; 4 test boşluğu | 1. düzeltme turu |

**T011 — 1. düzeltme turu:** `b765480`, birleştirme `e344c2e`. **2. inceleme (ayrı `sv-reviewer`, aralık `b6ea0d1..e344c2e`): ACCEPT — KRİTİK 0, YÜKSEK 0, ORTA 0, DÜŞÜK 5 (T011-D1…5).** Y1, O1–O3, D1–D7 kapandı (kod ve birim testi düzeyinde).

İncelemecinin çalıştırdıkları (Linux bulut kabı, 4 vCPU): fmt/clippy 0; 695 test × 2 (1 yük altında); yeni testler 3×; msvc hedefi için `sv-platform`/`sv-audio-io` clippy (yalnız tür denetimi); deny (çevrim içi)/audit 0; 32 mutasyon (29 öldü, 3 yaşadı). Windows CI 49038419464 (`e344c2e`) build + supply-chain **yeşil** (704 test). Karışma olayı (başka ajanın mutasyon betiği bu worktree'de koştu) için artık arandı: kalıntı yok. **Win32 kabuğunu (pencere, kancalar, Raw Input, kanal, tray) yerelde de CI'da da hiçbir test çalıştırmıyor**; gerçek Windows davranışının tamamı ÇALIŞTIRILMADI (T011-GC).

| Kalem | Önem | Özet | Karar |
|---|---|---|---|
| T011-D1 | DÜŞÜK | LL-hook yolunda "bırakma asla bastırılmaz" test edilmiyor | Ertelendi → T012 öncesi küçük tur |
| T011-D2 | DÜŞÜK | `try_set_ptt_gate` `Full`/`Closed` eşlemesi testsiz | Ertelendi → aynı tur |
| T011-D3 | DÜŞÜK (süreç) | `session.rs`'e görev dosyasındaki yasağa rağmen yazıldı | **Entegratör onayı vardı** (oturum içi, 2026-12-12): yalnız eklemeli `set_ptt_gate`/`set_ptt_config`/`try_set_ptt_gate`; görev dosyasına işlendi |
| T011-D4 | DÜŞÜK | Kanal sunucusu PID denetimi kimlik doğrulama değil, derinlemesine savunma | Belge notu → aynı tur |
| T011-D5 | DÜŞÜK | Bekçi/masaüstü/yükseltilmiş kaynaklı bırakmalar ayırt edilemiyor (sayaç yok) | Ertelendi → aynı tur (elle testte yanlış bırakmayı ölçmek için gerekli) |
| T011-GC | — | Elle: fare yan tuşu PTT'si raw-input oyunda >5 s (bekçi kesmemeli); numpad tuşunda titreme; UAC/Win+L/yükseltilmiş pencerede kapanma; tray yokken gizlenmeme; ikinci örnek; çıkış süresi; taşınabilir kipte `secrets.bin` yeri; cihaz tak/çıkar, uyku, ağ değişimi | Kullanıcı (Windows'a dönünce) |

**Karar (entegratör, 2026-12-12): T011 ACCEPTED (kısmi).**

**T009 — bağlama + 1. düzeltme turu:** birleştirmeler `f1dfd9d`, `b6ea0d1`. **2. inceleme (ayrı `sv-reviewer`): FIX_REQUIRED — KRİTİK 0, YÜKSEK 1, ORTA 3, DÜŞÜK 3.** O1–O4, D1, D3, D4 kapandı; D2 kısmen. Çalıştırdıkları: fmt/clippy 0; 670 test × 2 (1 yük altında); `call --adapt --expect-clean` 3/3 CLEAN (temiz yolda uyarlama hiçbir şey yapmıyor — uyarlamayı sınamaz); deny/audit 0; 24 mutasyon (11 öldü, 13 yaşadı); Windows CI 49036874464 (`b6ea0d1`) **yeşil**. Benzetim, gerçek ağ değil.

| Bulgu | Önem | Özet | Karar |
|---|---|---|---|
| Y1 | YÜKSEK | O4 düzeltmesinin (hızlı küçültme) getirdiği gerileme: 4,5–20 s aralıklı tekrarlayan gecikme patlamalarında hedef salınıyor; gizleme/atma/esnetme ≈10–60× artıyor (ör. 6 s'de bir +200 ms: 16 → 991) | 2. düzeltme turu. **Entegratör kararı:** önce doğal ses; hızlı toparlanma ancak buna zarar vermiyorsa kalır |
| O1 | ORTA | Uygulamada uyarlama açık, çalışma zamanında kapatma anahtarı yok | Ayar dosyasına anahtar (T011 ayar deposu) — T009 2. turundan sonra küçük entegrasyon adımı |
| O2 | ORTA | Yeni mantıkta 13 mutant yaşadı (10'u anlamlı) | 2. düzeltme turu |
| O3 | ORTA | ≤5 s sınırında pay yok (birçok durumda tam 5000 ms) | 2. düzeltme turu |
| D1–D3 | DÜŞÜK | Yeniden gönderme testi sabite ölçekleniyor; `path_stats` her tikte; uyumsuzluk yalnız bitrate'te aranıyor | 2. düzeltme turu |

Yoklama maliyeti (kalıcı darboğaz, benzetim): 16 s üst sınır başlangıç değeri olarak kalır; her yoklamanın maliyeti düşürülür (ilk kuyruk örneğinde vazgeç). Bu, T009'un **ikinci** başarısız incelemesidir; üçüncüsü blocker + çözüm planı demektir.

**T011-D + uyarlama anahtarı (küçük entegrasyon turu, 2026-12-13):** birleştirme `020ad18`. **Dar inceleme (ayrı `sv-reviewer`, aralık `12dcff0..020ad18`): ACCEPT — KRİTİK 0, YÜKSEK 0, ORTA 0, DÜŞÜK 2.** T011-D1, D2, D4, D5 ve T009 2. inceleme O1 (kapatma anahtarı: `settings.toml` `[platform] adaptive_network`, varsayılan açık) kapandı. PTT bekçisi artık art arda 2 "basılı değil" okumasında bırakır (kaybolan bırakmada mikrofon en kötü ≈500 ms açık; önce ≈250 ms); masaüstü değişimi/oturum/yükseltilmiş pencere yine anında. Çalıştırdıkları (Linux): fmt/clippy 0; 721 test × 2 (1 yük altında); yeni testler 5×; msvc hedefi clippy; 15 mutasyon (14 öldü, 1 eşdeğer). **Windows CI 49045030738 (`020ad18`) KIRMIZI** — bu turun dokunmadığı bir T009 testi (`sv-tools` `call.rs` `adapt_disabled_by_default_and_reported_when_enabled`: `--adapt --loss 0.2` ile 6 s içinde FEC açılmadı, `steps_down=1 steps_up=1 fec_on=0`); diğer adımlar (fmt, check, clippy, release derleme, sv-app/sv-platform/session_ptt testleri, supply-chain) yeşildi; `call --expect-clean` adımları, dumpbin ve artifact atlandı. Nedeni T009 3. incelemesinde aranıyor; `020ad18` yeşil sayılmaz.

| Kalem | Önem | Özet | Karar |
|---|---|---|---|
| T011-D6 | DÜŞÜK | Ayar dosyasında tek yanlış tür tüm dosyayı geçersiz kılar → PTT kullanan kişi sessizce açık mikrofona düşer; kullanıcıya bildirim yok | T012: geçersiz/okunamayan ayar dosyası için görünür uyarı (ve mümkünse alan bazlı geri düşüş) |
| T011-D7 | DÜŞÜK | Bekçi belgesi: "okunamayan durum" dalına bağlı tuşta ulaşılmaz; UIPI/masaüstü okuması "basılı değil" sayılır (2 okuma) | Belge düzeltmesi, T012 öncesi |
| T011-D8 | DÜŞÜK | Bırakma nedeni sayaçlarını uygulamada gösteren yer yok; günlük düzeyi INFO olduğu için satır görünmez | T012: tanılama görünümü (elle test için gerekli) |

**T009 — 2. düzeltme turu:** birleştirme `12dcff0`. **3. inceleme (ayrı `sv-reviewer`, aralık `5ff4544..12dcff0`): ACCEPT — KRİTİK 0, YÜKSEK 0, ORTA 3 (hepsi gerçek ağda ayar; biri bu turdan önce de vardı), DÜŞÜK birkaç.** Y1 (tekrarlayan patlamada salınım), O3, D1–D3 kapandı; O2 büyük ölçüde (32 mutant: 20 öldü, 12 yaşadı — sınır/temkinli yönde). Çalıştırdıkları (Linux bulut kabı, 4 vCPU; **benzetim**): fmt/clippy 0; 715 test × 2 (1 yük altında); uyarlama testleri × 3; `call --adapt --expect-clean` 3/3 CLEAN; deny (çevrim içi)/audit 0; kendi patlama desenleri (düzensiz aralık, eşik altı, değişen genlik, 121+ s aralık, patlama katarları, kayıpla birlikte, testere dişi, tıkanıklık + patlama): hiçbir desende yeni politika hem hızlı küçültme öncesi politikadan hem sabit T003'ten %0,2'den fazla kötü değil. Windows CI 49043532870 (`12dcff0`) **yeşil**.

Kırmızı koşu 49045030738 (`020ad18`) için hüküm: **testteki zamanlama varsayımı** (koşucu takıldı: B 296 yerine 228 frame oynattı, derinlik 240 ms; `--local`'de kayıp B'nin alışında enjekte edilir, A yalnız saniyede bir üretilen rapordan öğrenir; 6 s'lik koşuda 3–4 rapor). FEC bloğu `decide` içinde ilk ve koşulsuz çalışır, 2. turda değişmedi → ürün hatası değil. Düzeltme: yalnız test (ayrı küçük tur).

| Kalem | Önem | Özet | Karar |
|---|---|---|---|
| T009-D1 | ORTA | Yoklama vazgeçmesi 8 s'lik pencerenin tamamında tek RTT örneğiyle tetiklenir; sık takılan Wi-Fi'da (her saniye %20–30 olasılıkla +50–100 ms) hız 64 yerine 48 kbps'te kalır (benzetim: zamanın %27–65'i 64 kbps; önceki %80–97) | Ertelendi → T009-GC ayar turu (etki hafif: 48 kbps). Öneri: vazgeçmeyi yalnız ilk 2–3 örnekte kur |
| T009-D2 | ORTA | Uzun darboğazdan (≥1 dk) sonra geri çekilme 120 s sürdüğünden jitter hedefi yavaş iner (≈+100 ms, ≈25 s) | Ertelendi → T009-GC. Bilinçli takas: önce doğal ses |
| T009-D3 | ORTA | (Bu turdan önce de vardı) ≈65 kbps'lik dar bantta denetleyici 40 kbps'te 250 ms kalıcı kuyrukla takılır; oyun pingini etkiler | Ertelendi → T009-GC / T013 girdisi. Öneri: kuyruk boşalmıyorsa bir basamak daha in |
| T009-D4 | DÜŞÜK | Yaşayan mutantlar (A9, A16, J9 için sabitleme testi); `reset()` geri çekilme durumunu korur (belgele); tek tük sıra dışı geç pakette derinlik hedefi izlemiyor | Ertelendi → T009-GC |
| T009-GC | — | Elle (iki PC, gerçek ağ): 60 dk kayma; `clumsy` ile dinleme; gerçek tel bitrate; Wi-Fi'da `steps_down/steps_up` sayaçları; uzun yüklemeden sonra gecikme; neredeyse dolu çıkışta oyun pingi | Kullanıcı (Windows'a dönünce) |

**Karar (entegratör, 2026-12-13): T009 ACCEPTED (kısmi).** Uygulamada uyarlama varsayılan açık; `settings.toml` `[platform] adaptive_network = false` ile kapatılır. Tüm sayılar benzetimdir.

## T012 — Tam arayüz

**1. inceleme (ayrı `sv-reviewer`, aralık `1419f65..b275844`, 2026-12-13): ACCEPT — KRİTİK 0, YÜKSEK 0, ORTA 3, DÜŞÜK 8.** Çalıştırdıkları (Linux bulut kabı): fmt/clippy 0; 763 test × 2 (1 yük altında; `sv-app` 37); `sv-app` testleri ve SAS/istatistik testleri 5×; `sv-platform`/`sv-audio-io` msvc hedefi clippy 0 (`sv-app` msvc hedefi **ÇALIŞTIRILMADI** — `ring` için `lib.exe` yok); deny/audit 0; `Cargo.lock` aynı; 43 mutasyon (32 öldü, 11 yaşadı). Windows CI 49051625011 (`b275844`) **yeşil**. Arayüz hiçbir gerçek Windows makinede açılmadı (T012-GC, ÇALIŞTIRILMADI).

Eski SAS onayının yeni bağlantıya gitmesi (T006-D3): denetçi motor durum makinesini izledi — onay yalnız etkin davetli bağlantıda işler; geçici bağlantı düşünce oturum `Idle`'a gider ve yeni yerel komut olmadan yeni bağlantı kurulamaz; komutlar tek FIFO kuyruğunda. **Pencere fiilen sıfır**; ancak değişmez örtük, gelecekteki bir motor değişikliği (otomatik yeniden dinleme vb.) sessizce açabilir.

| Bulgu | Önem | Özet | Karar |
|---|---|---|---|
| O1 | ORTA | Boru hattı yokken (cihaz açılamadı vb.) ölçülmeyen sayaçlar "—" yerine "0" | 1. düzeltme turu |
| O2 | ORTA | Bağlantı değişiminden sonra tel bitrate'i ilk örnekte yanlış/"0" olabilir | 1. düzeltme turu |
| O3 | ORTA | "Düşen kritik olay" yuvasının testi yok; dolu kuyrukta `InviteReady`/`ResponseReady` düşerse ekran "Davet hazırlanıyor…"da kalır | 1. düzeltme turu (test; yuva küçükse eklenir, değilse kalıntı olarak kaydedilir) |
| D1 | DÜŞÜK | Geçici bağlantıda SAS kelimeleri her turda yeniden türetiliyor (≈50/s) | 1. düzeltme turu (önbellek) |
| D2 | DÜŞÜK | Kimlik yenilenince Güven sayfası eski parmak izini gösteriyor | 1. düzeltme turu |
| D3 | DÜŞÜK | Tuş atamada Escape testi eksik | 1. düzeltme turu |
| D4 | DÜŞÜK | Çıkışta son ayar değişikliği sessizce kaybolabilir | 1. düzeltme turu |
| D5 | DÜŞÜK | SAS ekranı yalnız Görüşme sayfasında | 1. düzeltme turu (sayfaya geç) |
| D6 | DÜŞÜK | Platform iş parçacığı başarısızken "PTT açık mikrofona düştü" uyarısı yalnız Ayarlar'da | 1. düzeltme turu (üst şerit) |
| D7 | DÜŞÜK | `SasView::for_tests` hata ayıklama derlemesinde görünür; `cargo test --release -p sv-app` derlenmez | Ertelendi (zararsız; CI debug koşar) |
| D8 | DÜŞÜK | (Önceden de vardı) `start_session` ve küçük dosya/pano işleri arayüz iş parçacığında bekletiyor | Ertelendi → T013 |
| T012-D9 | DÜŞÜK | SAS onayı komutunda bağlantı kimliği yok (`ConfirmSas(bool)`); şimdilik motor değişmezi koruyor | Motor regresyon testi 1. düzeltme turunda; `ConfirmSas { ok, epoch }` sv-core sözleşmesi ertelendi (entegratör sırası) |
| T012-D10 | DÜŞÜK | DOĞRULANMADI: egui/winit Windows'ta sol/sağ Shift/Ctrl/Alt'ı tuş olayı olarak verir mi; CapsLock/NumLock/ScrollLock eşlemeleri ölü kod | T012-GC |
| T012-E | — | Motorda karşılığı olmadığı için yok/kapalı: seviye çubuğu ve konuşma göstergesi, mikrofon testi ve ham/işlenmiş A/B (kabul kriteri **karşılanmadı**, kapsam kararıyla ertelendi), Windows ile başlat, `NsFallback` uyarısı, çalışırken cihaz/port değiştirme | Ayrı küçük görevler (entegratör sırası), T013'ten önce/sonra karar |
| T012-GC | — | Elle: iki PC'de SAS (1,5 s, "Kelimeler farklı", gizliyken); tuş atama (yan tuşlar, sol/sağ değiştiriciler, basılıyken yeniden atama); gizli ve simge durumunda 5 dk CPU/GPU; ayarlar (cihaz, port, bozuk dosya, salt-okunur, çıkışta kayıt); istatistiklerin gerçek değerlerle karşılaştırılması; Güven sayfası; %100/%150 DPI; uyarı şeritleri | Kullanıcı (Windows'a dönünce) |

**T012 — 1. düzeltme turu:** birleştirme `07764c4`. **2. inceleme (ayrı `sv-reviewer`, aralık `ac88880..07764c4`): ACCEPT — KRİTİK 0, YÜKSEK 0, ORTA 0, DÜŞÜK 4.** O1–O3 ve D1–D6 kapandı; T012-D9 için motor regresyon testi eklendi. Çalıştırdıkları (Linux bulut kabı): fmt/clippy 0; 771 test × 2 (1 yük altında); dolu-kuyruk testi yük altında 12/12; 10 mutasyon (7 öldü, 3 yaşadı); `Cargo.lock` aynı. Yerelde **ÇALIŞTIRILMADI:** deny/audit (CI'da yeşil), `sv-app` msvc hedefi clippy. Windows CI 49055818855 (`07764c4`) **yeşil**.

| Kalem | Önem | Özet | Karar |
|---|---|---|---|
| T012-D11 | DÜŞÜK | `link_seq` artışının ve `pipeline_measured = true` atamasının motor tarafında testi yok (3 mutant yaşadı; kod doğru) | Ertelendi → T013 sonrası küçük test turu |
| T012-D12 | DÜŞÜK | Kilit çekişmesi + aynı turda İptal/Yeni oda olursa kurtarılan eski oda kodu bir kare görünebilir (eski davet iptal edildiği için kabul edilemez; okuma ile bulundu, yeniden üretilmedi) | Ertelendi; öneri: yuvaya kuşak sayacı |
| T012-D13 | DÜŞÜK | Çıkışta yazıcı ≈0,5 s meşgulse son ayar değişikliği kaybolur (artık tek satır uyarıyla) | Ertelendi; asıl düzeltme `settings_saver.rs` ister |
| T012-D9 | DÜŞÜK | Geç onay testi yalnız "bağlantı düştükten sonra" durumunu sabitler; `ConfirmSas { ok, epoch }` açık kalır | Ertelendi (sv-core, entegratör sırası) |

**Karar (entegratör, 2026-12-13): T012 ACCEPTED (kısmi).** Açık kalanlar: T012-D7…D13, T012-E (mikrofon testi/seviye çubuğu vb. — "mikrofon testi ağ olmadan çalışır" kabul kriteri **karşılanmadı**, ertelendi), T012-GC (tüm elle kontrol listesi — arayüz gerçek Windows'ta hiç açılmadı).

## T013-A — Sertleştirme ve paketleme (bulutta yapılabilen kısım)

Birleştirme `c101c3a`. Entegratör onayı: `cargo-about` 0.9.3 (MIT OR Apache-2.0) yalnız CI aracı, sürümü sabit, workspace bağımlılığı değil. Uygulayıcının kapattığı açık: `sefavoice.exe` panik kancası kurmuyordu ve üçüncü taraf log hedeflerini (IP içeren `quinn_udp` uyarıları) süzmüyordu → `applog.rs` (süzgeç, dönen dosya, yük okumayan panik kancası).

**1. inceleme (ayrı `sv-reviewer`, aralık `3a8fdce..c101c3a`, 2026-12-13): FIX_REQUIRED — KRİTİK 0, YÜKSEK 1, ORTA 2, DÜŞÜK 7.** Çalıştırdıkları (Linux): fmt/clippy 0; 775 test × 2 (1 yük altında); T006-D5 testi yük altında 5/5 (uygulayıcı: 40/40 ve 30/30); deny (çevrim dışı)/audit 0; 9 mutasyon (7 öldü, 1 eşdeğer, 1 yaşadı). PowerShell betikleri ve MSVC bağlama yerelde **ÇALIŞTIRILMADI**. **Windows CI 49058680138 (`c101c3a`) KIRMIZI:** fmt/check/clippy/test/release derleme/`call --local` ve yeni `applog`/pano testleri yeşil; `cargo-about` kurulumu ve lisans üretimi yeşil; "Dagitim klasoru" adımı `check-pe` ile kaldı; dumpbin (dağıtım exe'si) ve artifact adımları atlandı.

| Bulgu | Önem | Özet | Karar |
|---|---|---|---|
| Y1a | YÜKSEK | Dağıtım exe'sinde libopus `__FILE__` yolu (CI kullanıcısının `.cargo` yolu) kalıyor; `/pathmap` işe yaramadı | 1. düzeltme turu (`/d1trimfile` + tanılama çıktısı); denetim kuralı gevşetilmez |
| Y1b | YÜKSEK | Manifestte `requestedExecutionLevel` sayımı 2 — büyük olasılıkla sayım hatası (DOĞRULANMADI) | 1. düzeltme turu (öğe sayımı + manifest metnini yazdır) |
| O1 | ORTA | Gömülü yazı tiplerinin (Hack, emoji-icon-font) telif bildirimleri `licenses/` içinde olmayabilir (artifact üretilmediği için DOĞRULANMADI) | 1. düzeltme turu |
| O2 | ORTA | `SetDefaultDllDirectories(SYSTEM32)` bazı ekran kartı sürücülerinde pencerenin açılmasını engelleyebilir — DOĞRULANMADI | T013-GC (iki PC'de ilk açılış); açılmazsa yedek: `LOAD_LIBRARY_SEARCH_DEFAULT_DIRS` |
| D1–D3, D5, D6 | DÜŞÜK | `about.toml` kabul listesi genel; log dosyası yeniden açılamayınca kalıcı kapanma; panik yolunda `try_lock` testi yok; betikte göreli yol; eski artifact yeniden eşlenmemiş exe yayımlıyor | 1. düzeltme turu |
| T013-D4 | DÜŞÜK | Dağıtım dışı derlemelerde panik satırındaki dosya yolu derleyenin `.cargo` yolunu içerebilir | Ertelendi (belge notu); dağıtım exe'sinde yeniden eşleniyor |
| T013-D7 | DÜŞÜK | (Önceden de vardı, şimdi daha pahalı) WASAPI ses iş parçacıkları akış başı/sonunda doğrudan log yazıyor; artık dosya kilidi + eşzamanlı yazma (dönüş sırasında bekleyebilir). Kare başına değil | Ertelendi → küçük ayrı tur (ADR-010: kilitsiz kuyruk) |
| T013-D8 | DÜŞÜK | `clipboard::paste_text` düz `String` döndürüyor (`app.rs` ister) | Ertelendi |

**T013-A — 1. düzeltme turu:** birleştirme `cc644da` (+ README `50c13a1`). **2. inceleme (ayrı `sv-reviewer`, aralık `cc3971b..50c13a1`): FIX_REQUIRED — KRİTİK 0, YÜKSEK 1, DÜŞÜK 1.** Çalıştırdıkları (Linux): fmt/clippy 0; 777 test × 2 (1 yük altında); deny/audit 0; 4 mutasyon (4 öldü). **Windows CI 49062795312 (`50c13a1`) KIRMIZI:** paketleme adımı C derlemesinden önce kaldı; artifact yok. Log'dan öğrenilen: `/pathmap` `__FILE__`'ı **değiştirmiyor**; `/d1trimfile` (iki biçimi de) derleniyor ve kırpıyor (yalnız deneme dosyasında; gerçek derlemede **ÇALIŞTIRILMADI**).

| Bulgu | Önem | Özet | Karar |
|---|---|---|---|
| Y1 | YÜKSEK | Deneme derlemesi `target\dist`'i cargo'dan önce oluşturuyor; cargo 1.100 `CACHEDIR.TAG` olmayan dizinde `cargo clean`'i reddediyor → taze her koşuda betik kalıyor | 2. düzeltme turu |
| D1 | DÜŞÜK | Deneme, asıl derlemeden farklı (eski) bir `cl.exe` seçebiliyor | 2. düzeltme turu |

Y1b, O1, D1 (`about.toml`), D5, D6 kodda düzeltildi ama Windows'ta **doğrulanmadı** (adıma ulaşılamadı); D2, D3 doğrulandı. Bu, T013-A'nın **ikinci** başarısız incelemesidir; üçüncüsü blocker + çözüm planı demektir. Kök neden her iki turda da aynı: PowerShell/MSVC adımları bulutta koşturulamıyor, her deneme bir Windows CI turu.

**T013-A — 2. düzeltme turu:** birleştirme `0c523ec` (yalnız `packaging/build-dist.ps1`). **3. inceleme (ayrı `sv-reviewer`, aralık `a9789b3..0c523ec`): ACCEPT — KRİTİK 0, YÜKSEK 0, ORTA 0, DÜŞÜK 5.** **Windows CI 49065145927 (`0c523ec`) yeşil** — paketleme yolu ilk kez uçtan uca koştu (pwsh 7.6.10, MSVC 14.52.37025, opusic-sys Ninja ile). Log'dan: `/d1trimfile` gerçek derlemeye ulaştı (ring 16/16, CMakeCache'te var; deneme ile aynı `cl.exe`); `check-pe` tüm denetimler geçti — DependentLoadFlags 0x0800, manifest `asInvoker`/`uiAccess=false`/PerMonitorV2 (öğe sayısı XML=1, regex=1), simge, 8 yasak yolun hiçbiri exe'de yok; `cargo about` + 4 yazı tipi bildirimi; dağıtım exe'sinde VC/UCRT çalışma zamanı DLL'i yok; artifact `sefavoice-portable-windows-x64` (12 dosya, `SefaVoice.exe` 20 123 136 bayt). Yerelde yalnız fmt koşuldu (bu turda Rust değişmedi); diğer kapılar **yalnız CI'da** doğrulandı. Y1a, Y1b, O1, D5, D6, CACHEDIR ve `cl.exe` seçimi Windows CI'da kapandı.

| Kalem | Önem | Özet | Karar |
|---|---|---|---|
| T013-D9 | DÜŞÜK | Betiğin "ikinci koşu / temizle / etiketsiz dizini kaldır" dalları Windows'ta hiç koşmadı (CI hep taze dizin) | T013-GC: betiği art arda iki kez çalıştır |
| T013-D10 | DÜŞÜK | Etiketsiz hedef dizini kaldırmada dar köşe durumları (ad denetimi, junction, dosya) — yalnız kasıtlı tuhaf `-TargetDir` ile | Ertelendi → küçük betik turu |
| T013-D11 | DÜŞÜK | Depo/kullanıcı profili dışındaki özel `-TargetDir` kırpılmıyor ve yasak listede değil | Ertelendi → aynı tur |
| T013-D12 | DÜŞÜK | `-TargetDir` deneme dizinini içerirse kafa karıştıran "ic hata" | Ertelendi → aynı tur |
| T013-D13 | DÜŞÜK | `check-pe` BILGI etiketi yanıltıcı (Rust panik konumlarını sayıyor) | Ertelendi → aynı tur |
| T013-GC | — | Elle: taşınabilir klasörü indir, `SHA256SUMS` doğrula, iki PC'de aç (O2: pencere her ekran kartında açılıyor mu); temiz Windows 10/11 ilk çalıştırma, SmartScreen/güvenlik duvarı kaydı, **Smart App Control (kullanıcı kararı)**; Process Monitor DLL denemesi; oyun etkisi (PresentMon, K/S/T, A/A) ve 60 dk oyun yükü; ≥1 saat fuzz | Kullanıcı (Windows'a dönünce) |

**Karar (entegratör, 2026-12-13): T013-A ACCEPTED (kısmi).** T013'ün ölçüm ve gerçek cihaz kriterleri (oyun etkisi, 60 dk yük, temiz Windows, DLL ele geçirme kanıtı) **ÇALIŞTIRILMADI**; T013-GC kapanmadan "geçti" yazılmaz. Açık: O2, T013-D4, D7…D13.

## T012-E — Arayüz eksikleri (seviye çubuğu, mikrofon testi, NS uyarısı, Windows ile başlat)

Birleştirme `0db118f`. Entegratör onayları: `sv-platform` `windows` kasasına `Win32_System_Registry` özelliği ve `autostart` modül satırı; `sv-engine/lib.rs`'e `meter` ve `mic_test` modül satırları. `sv-core`, `pipeline.rs`, `session.rs` değişmedi; `Cargo.lock` aynı.

**1. inceleme (ayrı `sv-reviewer`, aralık `cd1c73e..0db118f`, 2026-12-13): ACCEPT — KRİTİK 0, YÜKSEK 0, ORTA 0, DÜŞÜK 8.** Çalıştırdıkları (Linux): fmt/clippy 0; 813 test × 2 (1 yük altında); yeni testler yük altında 10×; deny/audit 0; 20 mutasyon (17 öldü, 3 yaşadı; ayırma enjeksiyonu `assert_no_alloc` ile yakalandı). **Windows CI 49071074494 (`0db118f`) yeşil** (829 test; `autostart::tests::registry_round_trip_in_scratch_hkcu_key` geçti; paketleme ve `check-pe` geçti). Gerçek mikrofon/cihazla hiçbir şey denenmedi.

Bilinen sınır: **NS geri düşüş uyarısı bugünkü derlemede hiç tetiklenmez** (sonora `DeadlineFallback` bildirmez; `EngineEvent::NsFallback` gönderen yok) — T008-B ile anlam kazanır.

| Kalem | Önem | Özet | Karar |
|---|---|---|---|
| T012E-D1 | DÜŞÜK | `WatchedNs::reset` iletimi test edilmiyor | Küçük düzeltme turu |
| T012E-D2 | DÜŞÜK | Mikrofon testinde eski sesi atma test edilmiyor (halka sınırlı) | Ertelendi |
| T012E-D3 | DÜŞÜK | Test sürerken gelen aramada kısa örtüşme penceresi (paylaşımlı kip, 10 s sınır) | T012-GC + küçük düzeltme turu (durum değişiminde doğrudan durdur) |
| T012E-D4 | DÜŞÜK | Pencere tepsiye gizlenince/Ayarlar'dan çıkınca test (ve kendini duyma) 10 s'ye kadar sürebilir (DOĞRULANMADI) | Küçük düzeltme turu |
| T012E-D5 | DÜŞÜK | Görüşme boyunca, pencere oyunun arkasındayken de ≈15 fps yeniden çizim (önce 4 fps); CPU/GPU etkisi ölçülmedi | Küçük düzeltme turu: odak yokken yavaş hıza düş (öncelik: oyun FPS'i) |
| T012E-D6 | DÜŞÜK | Kayıt yazma başarısız olunca kutu yanlış durumda ve kilitli kalıyor | Küçük düzeltme turu |
| T012E-D7 | DÜŞÜK | Kayıt testi boş üst anahtar bırakıyor; temizlikte `assert!` | Küçük düzeltme turu |
| T012E-D8 | DÜŞÜK | Belge yanlışı (`sqrt` kullanılıyor); NS izleyici taban çizgisi; test iş parçacığı MMCSS'siz | Belge → küçük tur; kalanı ertelendi |
| T012-GC (ek) | — | Gerçek mikrofonla çubuk ve kendini duyma; Bluetooth; hoparlörde ötme; test sürerken gelen arama; Windows ile başlat (yeniden açılış, boşluklu/Unicode yol, taşınmış klasör); çubuğun oyun sırasında CPU/GPU etkisi; "konuşuyor" eşiği (−40/−46 dBFS, DOĞRULANMADI) | Kullanıcı (Windows'a dönünce) |

**Karar (entegratör, 2026-12-13): T012-E ACCEPTED (kısmi).**

**Küçük düzeltme turu (T012-E ve T013 düşük bulguları):** birleştirme `a6101cc`. **Dar inceleme (ayrı `sv-reviewer`, aralık `54f0607..a6101cc`): ACCEPT — KRİTİK 0, YÜKSEK 0, ORTA 0, DÜŞÜK 3.** T012E-D1, D3, D4, D5, D6, D7, D8 (belge) ve T013-D10…D13 kodda kapandı. Çalıştırdıkları (Linux): fmt/clippy 0; 818 test × 2 (1 yük altında); 10 mutasyon (7 öldü, 3 yaşadı — hepsi `app.rs` bağlama satırları). Yerelde **ÇALIŞTIRILMADI:** deny/audit (CI'da yeşil). **Windows CI 49075154255 (`a6101cc`) yeşil** (834 test; kayıt testi geçti; `check-pe` tüm denetimler geçti, yeni hedef dizini girdisi dahil; libopus `__FILE__` kalıntıları kırpılmış biçimde 61 adet, kullanıcı yolu yok). Pencere odağı, testin durması ve çubuğun oyundaki etkisi gerçek Windows'ta **denenmedi**.

| Kalem | Önem | Özet | Karar |
|---|---|---|---|
| T013-D14 | DÜŞÜK | Kullanıcı profilinin **üst** dizini `-TargetDir` verilirse yeniden eşleme sırası yüzünden kullanıcı adı denetimden kaçabilir (yalnız kasıtlı tuhaf argümanla; varsayılan ve CI etkilenmez) | Ertelendi → sonraki betik turu (hedef eşlemesini başa al) |
| T012E-D9 | DÜŞÜK | Mikrofon testini durdurma çağrılarının (`app.rs`/`ui.rs` bağlama) birim testi yok | Ertelendi |
| T012E-D10 | DÜŞÜK | `command_starts_call` `matches!` kullanıyor; yeni komut türü sessizce "arama başlatmaz" sayılır | Ertelendi (durum olayı yedek) |
| T012-GC (ek) | — | Simge durumuna küçültülmüş pencere "gizli" sayılmıyor: yavaş hızda çizer, süren test devam eder | Elle bakılacak |

## T015 — macOS (Apple Silicon) deneme sürümü — yalnız `main-mac-trial` dalı

Birleştirmeler: `bec56d2` (T015-A ses), `01f6ac2` (T015-B uygulama). Entegratör onayları: yeni bağımlılık `security-framework =3.7.0` (yanında `security-framework-sys 2.17.0`, `core-foundation 0.10.1`; derleme anında indirme yok); `sv-app`'e macOS için doğrudan `objc2 =0.6.5`, `objc2-foundation =0.3.2`, `objc2-app-kit =0.3.2` (kilit dosyasında zaten vardı); `sv-audio-io`'ya macOS için `cpal` + `tracing`; `sv-secrets/lib.rs`'e `keychain` modül satırı; `deny.toml`/`about.toml`'a `aarch64-apple-darwin` hedefi.

**1. inceleme (ayrı `sv-reviewer`, aralık `4891df2..01f6ac2`, 2026-12-14): FIX_REQUIRED — KRİTİK 0, YÜKSEK 0, ORTA 3, DÜŞÜK 8.** Neden: macOS CI işi kırmızı; paketleme hiç koşmadı.

CI 49258581296 (`01f6ac2`):
- **Windows işi yeşil** (868 test; `check-pe` tüm denetimler geçti) — gerileme yok. **supply-chain yeşil.**
- **macOS işi (macos-15-arm64, macOS 15.8.3, Apple M1 sanal, Xcode 16.4) KIRMIZI.** Geçen adımlar: fmt, clippy `-D warnings`, sürüm derlemesi. İlk hata: `sv-dsp/tests/latency.rs` `hpf_matches_sonora`, fark 1.0166e-4 > 1e-4 (arm64 yuvarlama farkı; T015 öncesi test, mantık hatası değil). `cargo test` ilk hatada durduğu için `sv-engine`, `sv-net`, `sv-platform`, `sv-tools` testleri macOS'ta **ÇALIŞTIRILMADI**; arama testi, cargo-about, `build-app.sh`, codesign ve yükleme **ÇALIŞTIRILMADI** (çıktı dosyası yok).
- macOS'ta gerçekten koşup geçenler: Anahtar Zinciri kaydet/oku/üzerine yaz/sil; pano gizli işareti + metin + uzunluk sınırı. CoreAudio duman testleri "ok" dedi ama çıktı gizli olduğundan gerçek akış mı atlama mı **DOĞRULANMADI**.

Denetçinin yerel koşuları (Linux): fmt/clippy 0; 852 test × 2 (1 yük altında); deny/audit 0; 17 mutasyon (16 öldü).

| Kalem | Önem | Özet | Karar |
|---|---|---|---|
| T015-O1 | ORTA | macOS CI: tek test hatası sonraki tüm adımları ve kalan kasaları gizliyor | 1. düzeltme turu (`--no-fail-fast`, koşul düzeltmesi) |
| T015-O2 | ORTA | CoreAudio testlerinde atlama görünmüyor | 1. düzeltme turu (`--nocapture` adımı) |
| T015-O3 | ORTA | "Aygıt biçimi hiç değişmez" iddiası eksik: cpal akış açarken fiziksel biçimi (bit derinliği) ayarlayabilir; gerçekten değişip değişmediği **DOĞRULANMADI** | 1. düzeltme turu (belge) + T015-GC (Ses MIDI Ayarları'nda önce/sonra) |
| T015-D1 | DÜŞÜK | Anahtar Zinciri hatasında "kayıt dosyası" diyen ileti | 1. düzeltme turu |
| T015-D2 | DÜŞÜK | Mac'te sunulmayan özelliklerin kutuları kayıtlı ✓'yi gösteriyor | 1. düzeltme turu |
| T015-D3 | DÜŞÜK | Pano yapıştırmada hata ayıklama derlemesinde panik yolu; yanlış yorum | 1. düzeltme turu |
| T015-D4 | DÜŞÜK | Anahtar Zinciri testi başarısız olursa deneme kaydı kalıyor; boyut sınırı testle sabitlenmemiş | 1. düzeltme turu |
| T015-D5 | DÜŞÜK | `main.rs` yorum yanlışı (ortam değişkeni Windows'ta da okunuyor, yok sayılıyor) | 1. düzeltme turu |
| T015-D6 | DÜŞÜK | En düşük macOS sürümü 11.0 iddiası denenmedi (cpal 14.2+ API'lerine bağlanıyor olabilir) | 1. düzeltme turu: tanı çıktısı + BENIOKU'da DOĞRULANMADI |
| T015-D7 | DÜŞÜK | `fatal_to_code`: `Backend(1..=5)` başka türe çözülür (bugün üretilmiyor) | Ertelendi |
| T015-D8 | DÜŞÜK | `sv-dsp` `hpf_matches_sonora` arm64'te eşiği kıl payı aşıyor | 1. düzeltme turu (entegratör onayı: yalnız arm64'te eşik 3e-4; x86_64 aynı) |

**1. düzeltme turu:** birleştirme `b048eb4` (bekleyen kulaklık/akış-kaybı eki `b876ed9` + düzeltmeler `8ed9d7a`). **2. inceleme (ayrı `sv-reviewer`, aralık `01f6ac2..b048eb4`, 2026-12-14): FIX_REQUIRED — KRİTİK 0, YÜKSEK 1, ORTA 2, DÜŞÜK 3.** T015-O1, O2, O3 (belge), D1…D5, D8 kapandı; D6 tanı çıktısı T015-O5'i ortaya çıkardı.

CI 49265224287 (`b048eb4`): **Windows yeşil** (869 test, arama testleri 2/2 temiz, paketleme geçti); **supply-chain yeşil**; **macOS KIRMIZI**:
- Geçenler: fmt, clippy, sürüm derlemesi; CoreAudio duman testleri **gerçek akışla** (sanal aygıt, 20/21 geri çağrı, 0 kesinti); Anahtar Zinciri ve pano; cargo-about; `build-app.sh` baştan sona (Info.plist, ad-hoc imza `codesign -v --strict`, yerel yol yok, SHA256SUMS); çıktı `sefavoice-macos-arm64-trial` yüklendi (7.480.373 bayt).
- Testler: 818 geçti, **50 kaldı** — 42'si `127.0.0.N` (N≠1) adresleri macOS'ta olmadığı için (test ortamı), 8'i zamanlama.
- `call --local --backend fake --expect-clean`: **2/2 KİRLİ** (çalma kesintisi ≈%35, canlılık zaman aşımı 9, bayat/atlanan gönderim çerçeveleri; süre aşımı 0). Aynı ikili Linux'ta temiz.

Denetçinin yerel koşuları (Linux): fmt/clippy 0; 859 test × 2 (1 yük altında); deny/audit 0; sürüm `call` 2/2 temiz; 11 mutasyon koşuldu, hepsi öldü (2 pano mutasyonu Linux'ta derlenmediği için **ÇALIŞTIRILMADI**).

HPF farkının nedeni bulundu ve yeniden üretildi: başvuru kitaplığı (sonora) arm64'te birleşik çarp-topla (FMA) kullanıyor, bizim süzgeç kullanmıyor; x86_64'te `+fma` ile aynı 1.0165572e-4 çıktı. f64 başvuruya göre ikisi de ≤ 8.4e-5 (≈ −80 dBFS); duyulabilirlik **denenmedi**, beklenmiyor.

| Kalem | Önem | Özet | Karar |
|---|---|---|---|
| T015-Y1 | YÜKSEK | macOS'ta işlem hattı iş parçacıklarının önceliği yok; CI'da ses yolu kirli (uyku süreleri 100 ms+ aşıyor). Sanal koşucu etkisi mi gerçek M1'de de mi: **DOĞRULANMADI** | 2. düzeltme turu: QoS + zaman kısıtlı zamanlama (MMCSS'in macOS karşılığı, yalnız iki işlem hattı iş parçacığı), zamanlama tanı çıktısı; ADR-011 güncellenir |
| T015-O4 | ORTA | 42 ağ testi macOS'ta koşamadı (geri döngü takma adresleri yok) | 2. düzeltme turu: yalnız CI koşucusunda `lo0` takma adları (ürün ve paketleme betiği ağ ayarına dokunmaz) |
| T015-O5 | ORTA | İkili, macOS 14.2 API'sine zayıf olmayan bağla bağlı; en düşük sürüm 11.0 yazıyordu | 2. düzeltme turu: en düşük sürüm 14.2 |
| T015-D9 | DÜŞÜK | Mikrofon testi akışı ölünce boşta "ses kayboldu" uyarısı takılı kalabilir | 2. düzeltme turu |
| T015-D10 | DÜŞÜK | macOS'ta yeniden açma başarısız olursa otomatik yeniden deneme yok; uyarı metni deneme vaat ediyor | 2. düzeltme turu: metin; otomatik deneme ertelendi |
| T015-D11 | DÜŞÜK | HPF test eşiği mimariye göre seçiliyor, FMA'ya göre değil | 2. düzeltme turu |

Bu, T015'in 2. başarısız incelemesi; 3.'sü olursa kör döngü yerine engel + çözüm planı yazılır.

**2. düzeltme turu:** birleştirme `0769961`. Entegratör onayları: `sv-audio-io`'ya macOS için doğrudan `libc =0.2.191` (kilit dosyasında vardı; tek kenar eklendi), `mac_thread` modül satırı, `pipeline.rs`'te yalnız öncelik kayıt kolu, `fake.rs`'te sahte aygıt iş parçacığına macOS'ta öncelik (gerçek CoreAudio iş parçacığının yerine geçtiği için). **3. inceleme (ayrı `sv-reviewer`, aralık `b048eb4..0769961`, 2026-12-14): FIX_REQUIRED — KRİTİK 0, YÜKSEK 0, ORTA 1, DÜŞÜK 2.** T015-Y1 (CI koşucusunda), O4, O5, D9 (mantık + birim testi), D10, D11 kapandı.

CI 49275577126 (`0769961`): **Windows yeşil**, **supply-chain yeşil**, **macOS kırmızı — yalnız 1 test**:
- Zamanlama ölçümü (macOS 15 arm64 sanal koşucu, 300 tekrar): düz iş parçacığında 10 ms bekleme ortanca 25,7 ms / en çok 50 ms, 50 ms bekleme ortanca 38,8 ms / en çok 85 ms **geç** uyanıyor; öncelikli iş parçacığında (`TimeConstraint` kabul edildi) ortanca 0,3–1,4 ms, en çok ≈10 ms. Yani Y1'in koşucudaki nedeni düz iş parçacığı zamanlaması. Gerçek M1'de durum **DOĞRULANMADI**.
- `call --local --backend fake --expect-clean`: **2/2 temiz** (kesinti 0, canlılık zaman aşımı 0, süre aşımı 0; öncelik iki uçta da kayıtlı).
- Testler: 872 geçti, **1 kaldı** (`pipeline_threads::rx_produces_only_on_render_wake`, "canlılık turları: 2", beklenen ≥ 3). Ağ testlerinin 42'si artık geçiyor (115 takma adres).
- Paket: `minos 14.2`, imza geçerli, yerel yol yok, çıktı 7.477.265 bayt.

Denetçinin yerel koşuları (Linux): fmt/clippy 0; 865 test × 2 (1 yük altında); deny/audit 0; 13 mutasyon (12 öldü, 1 eşdeğer). FFI imzaları `libc` kasası kaynağıyla karşılaştırıldı (Apple SDK başlıklarıyla değil).

| Kalem | Önem | Özet | Karar |
|---|---|---|---|
| T015-O6 | ORTA | `rx_produces_only_on_render_wake` sabit 300 ms uyuyup ≥ 3 canlılık turu bekliyor; test önceliği bilerek kapalı, koşucuda düz iş parçacığı 39–83 ms geç uyanıyor | 3. düzeltme turu: sabit uyku yerine koşulu bekle (ürün eşiği değişmez) |
| T015-D12 | DÜŞÜK | macOS'ta öncelik durumunu doğrulayan test yok; `QosOnly` yolunda durum kısa süre "kayıtlı" görünüp sonra düzeliyor | 3. düzeltme turu |
| T015-D13 | DÜŞÜK | Zaman kısıtı değerleri (hesap %75, kısıt %85, dönem 10 ms) kaynaktan okunmadı; ses çalışma grubuna (`os_workgroup`) katılım yok | **DOĞRULANMADI** olarak açık; T015-GC'de gerçek M1'de kesinti dinlenir |

### ENGEL — T015 üç kez incelemeden geçemedi (2026-12-14)

Kural gereği kör döngü yerine durum ve çözüm planı:
- **Neden üç tur sürdü:** macOS kodu bulutta çalıştırılamıyor; her tur CI'ın ilk kez gösterdiği bir katmanı açtı (1: tek test hatası her şeyi gizliyordu; 2: ağ testleri + iş parçacığı önceliği; 3: tek test varsayımı). Bulgular her turda azaldı ve hiçbiri tekrar etmedi.
- **Kalan:** ürün kodunda açık KRİTİK/YÜKSEK/ORTA yok. Kalan tek ORTA bulgu bir **test** varsayımı (T015-O6).
- **Plan:** dar 3. düzeltme turu — yalnız `sv-engine/tests/pipeline_threads.rs` (koşulu bekle) ve `sv-engine/tests/mmcss.rs` + `pipeline.rs` kayıt kolu (T015-D12). Ürün eşiği, zamanlama değeri ya da başka dosya değişmez. Ardından dar inceleme + CI.
- **Çıkış ölçütü:** macOS CI yeşil olursa T015 "ACCEPTED (kısmi)" olur (elle testler T015-GC açık kalır). Yine kırmızı olursa yeni tur açılmaz: macOS CI'da zamanlamaya duyarlı testlerin kapsamı kullanıcıyla konuşulur.

**3. düzeltme turu (dar):** birleştirme `8ff1351`. **4. inceleme (ayrı `sv-reviewer`, aralık `0769961..8ff1351`, 2026-12-14): fark için ACCEPT — KRİTİK 0, YÜKSEK 0; T015-O6 ve D12 kapandı.** Ancak çıkış ölçütü (macOS CI yeşil) **karşılanmadı**.

CI 49281622029 (`8ff1351`): **Windows yeşil** (875 test; öncelik kaydı iki iş parçacığında "Registered"; arama testleri 3 × 2/2 temiz; `check-pe` geçti); **supply-chain yeşil**; **macOS kırmızı — 872 geçti, 2 kaldı** (ikisi de bu turda dokunulmayan dosyalarda ve bir önceki koşuda geçmişti):
- `session_quic::simultaneous_paired_calls_converge_over_real_quic` — 19. turda "Karşı taraf görüşmeyi kapattı." (`session_quic.rs:553`).
- `session_adapt::adaptation_reacts_to_impairment_recovers_and_resets_per_call` — B tarafı 60 sn içinde "bozulmuş" durumda yakalanamadı (`session_adapt.rs:291`).
- Diğer her şey geçti: düzeltilen iki test, öncelik testi, zamanlama ölçümü (öncekiyle aynı aralık), `call --expect-clean` 2/2 temiz (kesinti 0), paketleme (`minos 14.2`, imza geçerli, yerel yol yok), çıktı `sefavoice-macos-arm64-trial` 7.477.432 bayt.

Denetçinin yerel koşuları (Linux): fmt/clippy 0; 865 test × 2 (1 yük altında); `pipeline_threads` 20/20; 4 mutasyon, 4'ü öldü. Hedefler arası clippy yerelde **ÇALIŞTIRILMADI** (C çapraz derleyici yok); macOS kodu yalnız macOS CI'da derlendi.

| Kalem | Önem | Özet | Karar |
|---|---|---|---|
| T015-O7 | ORTA | Aynı anda arama testinde macOS CI'da bir tur "karşı taraf kapattı" ile bitti. Koşucunun geç zamanlaması mı, eşzamanlı arama ayıklamasında gerçek bir yarış mı: **DOĞRULANMADI** (gerçekse Windows'u da ilgilendirir) | Açık — kullanıcıya danışılacak (ENGEL planı) |
| T015-O8 | ORTA | Uyarlama testinde B tarafı bozulmuş durumda yakalanamadı (uyarlama yaptı: 4 değişiklik); büyük olasılıkla yoklama zamanlaması, **DOĞRULANMADI** | Açık — aynı |
| T015-D14 | DÜŞÜK | `mmcss.rs` macOS açıklaması negatif çekirdek kodunu yanlış sınıflayabilir (yalnız tanı metni) | Ertelendi |
| T015-D15 | DÜŞÜK | macOS CI'da öncelik durumu satırları görünmüyor (`--nocapture` adımı yok) | Ertelendi |

**ENGEL sürüyor (2026-12-14):** çıkış ölçütü tutmadı; plan gereği yeni düzeltme turu açılmadı. T015 kabul edilmedi. Deneme paketi CI'da üretiliyor ve ses yolu CI'da temiz; elle deneme (T015-GC) kabulden bağımsız yapılabilir.

**Kök neden araştırması (kullanıcı onayı 2026-12-14; ayrı `sv-reviewer`, salt okunur, kod `8ff1351`):**
- **T015-O7 → TEST YAPAYLIĞI (güven yüksek), ürün yarışı değil.** Oturum iş parçacığı durumu olaylardan önce yayımlıyor (bilerek). Test iki taraf "boşta" görünür görünmez olay kuyruğunu boşaltıyor; önceki turun olağan "karşı taraf kapattı" olayı boşaltmadan sonra gelirse sonraki tur onu kendi hatası sayıyor. Yeniden üretim: durum yayımından sonra 60 ms gecikme eklenince 3/3 kaldı, 20. kapanışa eklenince CI'daki iletiyle birebir aynı hata; önerilen test düzeltmesiyle 3/3 ve 25/25 geçti. Doğal koşullarda (Linux, tek çekirdek + yük + düşük öncelik) 10 koşuda 1 kez aynı kalıpla görüldü. Üründe etkisi yok.
- **T015-O8 → gerçek ama DÜŞÜK bir ürün boşluğu (uyarlayıcı, T009) + yoklama yapaylığı değil.** Tam kesintiden sonra QUIC ≈75 kayıp paketi yol açılınca bildiriyor; o karar aralığında 10'dan az paket gönderilmişse kayıp oranı 0 sayılıyor ve taban yine ilerletiliyor, yani kayıp bilgisi siliniyor. Karar anı yolun açılmasından sonraki ≈200 ms'ye denk gelirse o taraf FEC'i hiç açmıyor (hız yine düşüp toparlanıyor). Yeniden üretim (Linux, kesinti evresi 150–300 ms kaydırılarak): düzeltmesiz 4/15 kaldı, düzeltmeyle 15/15 geçti; iki koşu CI'daki sayılarla birebir aynı. İşletim sisteminden bağımsız (Windows dahil). Gerçek kullanımda sıklığı **DOĞRULANMADI**; etkisi küçük (kesinti zaten bitmiş; kayıp sürerse ≈1 sn sonra FEC açılıyor).
- Yüz kez tekrar hedefine ulaşılamadı (koşu başına 35–138 sn); ana kanıt gecikme/evre enjeksiyonu. macOS'ta hiçbir şey çalıştırılmadı.

**Karar (entegratör):** O7 — yalnız test düzeltmesi (kapanışın kendi olaylarını bekle, sonra boşalt); ürün sırası değişmez. O8 — **ürün düzeltmesi** (az paketli aralıkta kayıp arttıysa tabanı ilerletme) + birim testleri; oturum testinin sıkı denetimi gevşetilmez. Ek olarak tanı: iki test hata anında iz basıyor, macOS CI iki testi 20'şer kez koşturuyor (birleştirme `1215b85`, engelleyici olmayan adımlar).

**O7/O8 düzeltme turu:** birleştirme `3d63d24` (tanı `1215b85` dahil). Entegratör onayı: `sv-engine/src/adapt.rs`'te yalnız kayıp tabanı mantığı (T009 kodu; Windows'u da etkiler). **5. inceleme (ayrı `sv-reviewer`, aralık `8ff1351..3d63d24`, 2026-12-14): ACCEPT — KRİTİK 0, YÜKSEK 0, ORTA 0, DÜŞÜK 3.** T015-O7, O8, D15 kapandı.

**CI 49306097476 (`3d63d24`): üç iş de yeşil.**
- macOS (macos-15 arm64 sanal koşucu): 877 test geçti, 0 kaldı, 12 yok sayıldı; tekrar döngüleri `simultaneous_paired_calls…` 20/20 ve `adaptation_reacts…` 20/20; öncelik iki iş parçacığında kayıtlı (QoS + zaman kısıtı); `call --expect-clean` 2/2 temiz; CoreAudio duman testleri gerçek akışla (sanal aygıt); Anahtar Zinciri testi geçti; paket: `minos 14.2`, ad-hoc imza geçerli, yerel yol yok; çıktı `sefavoice-macos-arm64-trial` 7.476.773 bayt.
- Windows: 886 test geçti, 0 kaldı; yeni uyarlayıcı testleri, `adapt_controller` 20/20, `session_adapt` 3/3; arama testleri 3 × 2/2 temiz; `check-pe` geçti; çıktılar `sefavoice-portable-windows-x64` 8.498.638 bayt, `sefavoice-dev-windows-x64` 10.815.306 bayt.
- supply-chain yeşil.

Denetçinin yerel koşuları (Linux): fmt/clippy 0; 868 test × 2 (1 yük altında); uyarlayıcı birim testleri, `adapt_controller`, `session_adapt` 10'ar kez 10/10; 8 mutasyon (7 öldü). Yerelde **ÇALIŞTIRILMADI:** deny/audit (kilit dosyası değişmedi; CI'da yeşil), hedefler arası clippy.

| Kalem | Önem | Özet | Karar |
|---|---|---|---|
| T015-D16 | DÜŞÜK | Yeni davranışın yan etkisi: iki taraf sessizken (saniyede 1–2 paket) tek bir kayıp artık atılmıyor; ≈10 paket birikince FEC açılıp hız ≈5 sn 40–48 kbps'ye inebiliyor (kademe düşmesi ve gecikme yok). Gerçek kullanımda sıklığı **DOĞRULANMADI** | Ertelendi → T009-GC ayarı (taşınan taban için süre sınırı ya da daha büyük payda) |
| T015-D17 | DÜŞÜK | Yalnız gönderilen/kayıp sayaçlarının taşındığını sabitleyen test yok (mutasyon yaşadı; kod doğru) | Ertelendi → küçük test turu |
| T015-D18 | DÜŞÜK | Kesinti sonrası kayıp oranı tek aralıkta %100 okunuyor (eski davranış, artık daha çok evrede); FEC + iki kademe düşüş, ≈9 sn'de toparlanma | Ertelendi → T009-GC ayarı |

**Karar (entegratör, 2026-12-14): T015 ACCEPTED (kısmi). ENGEL kapandı** (çıkış ölçütü: macOS CI yeşil — karşılandı). Açık: T015-D7, D13, D14, D16, D17, D18 ve bilinen sınırlar (varsayılan aygıt değişimini izlemez; izin penceresi ile 5 sn açılış sınırı; yeniden açma başarısız olursa otomatik deneme yok; akış açılırken aygıtın fiziksel biçimi değişebilir — T015-O3). **Gerçek Mac'te hiçbir şey çalıştırılmadı; T015-GC (elle test) ÇALIŞTIRILMADI.**

### T015-GC / M1 — ilk gerçek görüşme (elle, kullanıcı bildirimi, 2026-12-14)

Kullanıcının bildirdiği (entegratör tarafından gözlenmedi; ölçüm değil): M1 Mac (`sefavoice-macos-arm64-trial`) ↔ ağabeyinin Windows PC'si (`sefavoice-portable-windows-x64`), CI 49306097476 çıktıları, **ayrı evler**, modem ayarına dokunulmadan.
- Mac'te uygulama açıldı; mikrofon testi ve seviye çubuğu çalıştı.
- İlk deneme başarısız: "Yanıt kodundaki adreslere ulaşılamadı" — Windows tarafında STUN seçeneği kapalıydı (yanıt kodu yalnız ev içi adres taşıyordu). İki tarafta STUN açılınca bağlandı.
- Ekran: "Eşleşme tamamlandı", "Durum: Görüşmede", "Bağlantı: doğrudan (NAT delindi)". Kullanıcı: konuşma sorunsuz, "gecikme neredeyse yok".
- **Kaydedilmeyenler (DOĞRULANMADI):** macOS ve Windows sürümleri, ses aygıtları, internet sağlayıcıları/NAT türü, görüşme süresi, istatistik değerleri, gürültü engelleme kipi. Gecikme ölçülmedi (kulak izlenimi).
- Bulgu (kullanılabilirlik, DÜŞÜK, T015-D19): ayrı evlerde STUN kapalıyken katılan tarafa "dış adres yok, karşı taraf ulaşamayabilir" uyarısı yok; hata iletisi nedeni söylemiyor. Ertelendi → arayüz turu.

## T016-A — Bağlanma kolaylığı, ilk kısım (STUN onayı, uyarılar, adres tazeliği) — `main-ns-ui`

### İnceleme 1 (2026-12-14) — `1d23964..d97fecc` — FIX_REQUIRED

Bağımsız inceleyici (yazardan ayrı ajan). KRİTİK/YÜKSEK yok; 4 ORTA, 6 DÜŞÜK.

Çalıştırılanlar (inceleyicinin bildirdiği gerçek çıktı): Linux'ta `fmt` 0, `clippy -D warnings` 0, `cargo test --workspace --locked` iki kez 887 geçti / 0 kaldı (ikincisi CPU yükü altında), yeni testler 10×, 12 mutasyon (9 yakalandı, 3 kaldı: ikisi eşdeğer, biri gerçek test boşluğu). `deny`/`audit` yerelde ÇALIŞTIRILMADI (Cargo.lock değişmedi); CI supply-chain yeşil. CI 49409598798 (`d97fecc`): Windows 897 geçti / 0 kaldı, çağrı testi 2/2 CLEAN, paketler yüklendi; macOS arm64 896 geçti / 0 kaldı, çağrı 2/2 CLEAN, tekrar döngüleri 20/20 ve 20/20. Arayüz (ui.rs/app.rs) yalnız okundu; gerçek cihaz, iki PC ve gerçek STUN sunucusu testi ÇALIŞTIRILMADI.

| No | Önem | Bulgu | Karar |
|---|---|---|---|
| T016-O1 | ORTA | Onay kutusu kaldırıldığında dar bir yarış penceresinde bir STUN sorgusu (ve DNS) yine çıkabiliyor (`query_stun` dönemi ilk yoklamada okuyor). Yeniden üretildi. | Düzeltme turu 1 |
| T016-O2 | ORTA | Karşı tarafın duyurduğu adres listesi, şu an çalışan adresi ve saklı tüm adresleri kayıttan itebiliyor (`persist_learned`). Yeniden üretildi. | Düzeltme turu 1 |
| T016-O3 | ORTA | Geçersiz sunucu yazılınca kutu kapalı görünüyor ama dosyada onay kalıyor, yeniden açılışta geri geliyor (okuyarak bulundu). | Düzeltme turu 1 |
| T016-O4 | ORTA | Yeni "yalnız ev ağı adresi" hata metinleri güvenlik duvarı ipucunu düşürüyor; aynı evdekileri yanıltır. | Düzeltme turu 1 |
| T016-D1 | DÜŞÜK | Motora kayıtlı sunucu yerine metin kutusundaki değer gidiyor. | Düzeltme turu 1 |
| T016-D2 | DÜŞÜK | Listesini sürekli değiştiren eş, gizli depoya 5 sn'de bir yazdırabiliyor. | Düzeltme turu 1 (60 sn'de en çok bir yazma) |
| T016-D3 | DÜŞÜK | Kullanılamaz aralıklar (0/8, 240/4, 198.18/15, belge aralıkları) kaydedilip aranıyor; eşleşmiş eş bize 4 keyfi adres kaydettirebilir ve bu artık yeniden başlatmada da kalıyor (SECURITY.md'deki 60 sn sınırı notu artık tutmuyor). | Aralık süzgeci: düzeltme turu 1. "Yalnız el sıkışması tamamlanmış adresi kaydet/yokla": T016-B'ye ertelendi (T016-B başlamadan önce şart). SECURITY.md güncellemesi: Fable. |
| T016-D4 | DÜŞÜK | Ağ değişince eski STUN adresinin silinmesini sınayan test yok. | Düzeltme turu 1 |
| T016-D5 | DÜŞÜK | Metinler: "bağlanılamaz" fazla kesin; modemin dış IP'sini elle girme önerisi kullanıcının "modeme dokunmayalım" kararıyla uyumsuz; "çoğu zaman yine kurulur" ölçülmemiş. | Düzeltme turu 1 |
| T016-D6 | DÜŞÜK | Ürün kodunda yalnız debug derlemede var olan test kancası. | Kabul edildi (release'te yok; hiçbir ayar tetiklemiyor) |

### Düzeltme turu 1 (2026-12-15) — `902aaa4` (birleştirme `b64e295`)

Yazarın bildirdiği (Linux): `fmt` 0, `clippy` 0, `cargo test --workspace --locked` iki kez 921 geçti / 0 kaldı, release derleme 0, 9 mutasyon yakalandı. Windows/macOS hedefli clippy ÇALIŞTIRILMADI (çapraz C derleyicisi yok); `deny`/`audit` ÇALIŞTIRILMADI (Cargo dosyaları değişmedi). O1–O4 ve D1–D5 için düzeltme ve test eklendi; D6 olduğu gibi. Sapmalar: D2 (60 sn'de en çok bir yazma) yüzünden bir QUIC testi görüşme bitince denetleyecek biçimde değiştirildi; O2'ye bağlantı başına `learned_base` anlık görüntüsü eklendi.

Yazarın açık notları: (1) D3 süzgeci yalnız öğrenilen/saklanan/yeniden aranan adreslerde; davet/yanıt kodundaki adaylar `sv-net` içinde süzülmüyor (entegratör kuyruğu, ertelendi). (2) Ağ değişirken yolda olan bir STUN yanıtı eski ağın adresini geri ekleyebilir. (3) Metinlerdeki "Windows güvenlik duvarı" macOS deneme sürümünde de görünüyor → T017/T019 metin tablosunda platforma göre ayrılacak.

### İnceleme 2 (2026-12-15) — `c48a54c..902aaa4` — ACCEPT → **T016-A ACCEPTED (kısmi)**

Bağımsız inceleyici (yazardan ve ilk inceleyiciden ayrı ajan). KRİTİK/YÜKSEK/ORTA yok. O1–O4, D1–D5 kapandı (D3'ün "yalnız el sıkışması kanıtlı adres" kısmı T016-B'de). Linux: `fmt` 0, `clippy` 0, `cargo test --workspace --locked` iki kez 921 geçti / 0 kaldı (ikincisi CPU yükü altında), yeni testler 10×, release derleme 0, 14 mutasyon (12 yakalandı, 2 eşdeğer). Release kipinde `session_fsm` 16 test bilerek kalıyor (test anahtarı release'te etkisiz — D3 süzgecinin kapatılamadığının kanıtı). Arayüz yalnız okundu; gerçek cihaz/iki PC/gerçek STUN ÇALIŞTIRILMADI.

CI 49425315692 (`b64e295`): supply-chain başarılı. **Windows başarılı:** 932 geçti / 0 kaldı; çağrı testleri (varsayılan, `--ns light`, `--ns strong`, `--adapt`) hepsi 2/2 CLEAN. **macOS arm64 BAŞARISIZ:** testler 931 geçti / 0 kaldı, varsayılan çağrı 2/2 CLEAN, tekrar döngüleri 20/20 ve 20/20; ama `call --ns strong --expect-clean` 3 denemede 1 CLEAN (deadline_miss 1 ve 2). Bu adım T008-B1 yoludur, T016-A farkı ona dokunmuyor → T008-B1'e bulgu olarak yazıldı (T008B-O2), T016-A kabulünü engellemez.

"Kısmi" gerekçesi: iki evde elle deneme ve gerçek STUN sunucusuyla deneme yapılmadı.

Ertelenen DÜŞÜK bulgular (hepsi T016-B'de aynı koda dokunulurken ele alınacak):

| No | Bulgu | Gerekçe |
|---|---|---|
| T016-D7 | Ağ değişirken yolda olan STUN yanıtı eski ağın dış adresini geri ekleyebilir. | Zararsız bayat aday; gizlilik etkisi yok. |
| T016-D8 | Gelen bağlantının (her seferinde değişen) kaynak adresi listenin başına yazılıyor; 3 aramada kararlı adresi itebilir (T010 O3 kuralıyla çelişir). Önceki durumdan daha iyi. | T016-B'de "yalnız kanıtlı adres" işiyle birlikte: yalnız bizim aradığımız adres başa. |
| T016-D9 | QUIC testi sabit 8 sn bekliyor (yüklü CI'da oynak olabilir), görüşme içi yazmayı artık kanıtlamıyor. | T016-B'de koşul bekleyen biçime çevrilecek. |
| T016-D10 | "Windows güvenlik duvarı" metni macOS'ta da görünüyor. | T017/T019 metin tablosunda platforma göre. |

## T016-B — Hazır bekleme + çalma (tek tuşla arama) — `main-ns-ui`

Uygulama `a29364e` (birleştirme `b0bd2e9`).

Yazarın bildirdiği (Linux, yalnız loopback ve sahte saat): `fmt` 0, `check`, `clippy` 0, `cargo test --workspace --locked` iki kez 967 geçti / 0 kaldı / 9 yok sayıldı, release derleme 0, eşzamanlı arama testi 20/20, fuzz (control_frame, secrets_record) 120'şer sn çökme yok, 13 mutasyon (12 yakalandı, 1 eşdeğer). ÇALIŞTIRILMADI: `cargo deny` advisories, `cargo audit`, Windows/macOS hedefli clippy, `sv-app/app.rs` ve `ui.rs` derlemesi (ilk kez CI'da derlenecek), gerçek cihaz / iki ev.

YAPILMADI (yazar bildirdi): (1) "adres kodu" yedeği — plan var, ayrı iş; (2) sistem bip sesi — `windows` ve `objc2-app-kit` crate'lerinde yeni özellik bayrağı gerekir (entegratör kuyruğu). İkisi **T016-C** olarak ayrıldı; kullanıcı kararı "bildirim bip olsun" T016-C bitene kadar karşılanmış sayılmaz (şimdilik yalnız pencere dikkat isteği var).

CI 49443948253 (`b0bd2e9`): supply-chain başarılı; **macOS arm64 başarılı** (sv-app orada derlendi); **Windows BAŞARISIZ** — `cargo test` adımında `session_quic::paired_call_with_consent_queries_stun_once_and_peer_stores_found_address` kaldı: `raw_datagrams_sent` 2, beklenen 1 ("tek STUN isteği"). T016-B'nin yeniden yazdığı test; gerçek bir ikinci dış istek mi (onay kuralı açısından önemli) yoksa sayaç/yeniden gönderim mi — DOĞRULANMADI, inceleyiciden beklenecek.

Plandan sapmalar (inceleyiciye soruldu): oda açıkken gelen eşleşmiş arama artık otomatik bağlanmıyor, çalıyor; kanıtlı adres öne alındığı için bazı `session_fsm` beklentileri değişti; görüşme/yeniden bağlanma sırasındaki bacak yenilemede çalma kapısı yok; gizli kayıt biçimi v3'e taşınıyor (eski sürüm v3'ü okuyamaz); hazır bekleme açıkken oturum uygulama açılışında başlıyor (güvenlik duvarı notu görülmüşse).

DOĞRULANMADI: gerçek modemlerin UDP zaman aşımı (20 sn yeter mi), port koruması, gerçek NAT'ta eşzamanlı arama; quinn'in 20 baytlık yoklamayı sessizce atması yalnız loopback'te ve quinn 0.11 kaynağı okunarak görüldü.

### İnceleme 1 (2026-12-15) — `22153a5..a29364e` — FIX_REQUIRED (1 YÜKSEK, 3 ORTA)

Bağımsız inceleyici. Linux (4 çekirdekli VM): `fmt`/`check`/`clippy` 0; `cargo test --workspace --locked` iki kez 967 geçti / 0 kaldı / 9 yok sayıldı (ikincisi CPU yükü altında); release derleme 0; yeni testler 10×; eşzamanlı arama testi 20/20; `cargo deny check` ok; `cargo audit` 421 crate, açık yok; 15 mutasyon (12 yakalandı, 3 kaldı). Fuzz inceleyicide ÇALIŞTIRILMADI. `app.rs`/`ui.rs` yalnız okundu (CI'da derlendi, clippy temiz). Gerçek cihaz / iki ev / gerçek STUN: ÇALIŞTIRILMADI.

CI 49443948253: **Windows BAŞARISIZ** (623 geçti / 1 kaldı; adım ilk hatada durduğu için sonraki crate'ler ve Windows çağrı testleri ÇALIŞTIRILMADI); **macOS başarılı** (1032 geçti / 0 kaldı, çağrı 2/2 CLEAN, `--ns strong` 2/2 CLEAN, tekrar döngüleri 20/20 ve 20/20); supply-chain başarılı.

Çalma kapısı sağlam bulundu: iki taraf kabul etmeden sesin yakalandığı, gönderildiği ya da çalındığı bir yol yok (RING bilen eşler için); mikrofon kabulden önce açılmıyor; yoklama tam 20 bayt, yanıtlanmıyor; kanıt yalnız tamamlanmış sabit-anahtarlı el sıkışmasının adresine yazılıyor (taşıma hariç, O2); log'da anahtar/kod/adres yok. T016-D7, D8, D9 kapandı; D3 kalanı kısmen (D6).

| No | Önem | Bulgu | Karar |
|---|---|---|---|
| T016B-Y1 | YÜKSEK | Windows CI kırmızı: `paired_call_with_consent_queries_stun_once_and_peer_stores_found_address` — ham datagram sayısı 2, beklenen 1. Olası neden (DOĞRULANMADI): aynı STUN sorgusunun 500 ms sonra yeniden gönderimi. | Düzeltme turu 1: önce gerçek neden bulunacak (ikinci bir **sorgu** ise onay kuralı kusuru → motor düzeltilir; aynı sorgunun yeniden gönderimi ise test kuralın anlamını sınayacak). Windows test adımına `--no-fail-fast`. |
| T016B-O1 | ORTA | Otomatik kabul yolu kalmış: oda açıkken RING bildirmeyen (eski sürüm ya da biti silen) eşleşmiş eş doğrudan bağlanıyor, mikrofon "Kabul et" olmadan açılıyor. Kullanıcı kararına aykırı. | Düzeltme turu 1: eşleşmiş gelen bağlantı, karşının yeteneği ne olursa olsun yerelde hep çalar; ses yalnız yerel kabulden sonra. |
| T016B-O2 | ORTA | v2→v3 taşıma tüm eski adresleri "kanıtlı" sayıyor; oysa v2'de eşin duyurduğu ve davet adresleri de vardı → 14 gün yoklanırlardı. | Düzeltme turu 1: taşımada kanıt zamanı 0. Sonuç: güncellemeden sonra hazır bekleme ilk normal aramadan sonra çalışır. |
| T016B-O3 | ORTA | SECURITY.md güncel değil (v2 atıfları, kalan riskler). | Fable (bu commit'te). |
| T016B-D1 | DÜŞÜK | Gelecek tarihli kanıt zamanı 14 günü aşan yoklamaya yol açar. | Düzeltme turu 1 |
| T016B-D2 | DÜŞÜK | macOS'ta uyku sırasında saat ilerlemiyor; 14 gün "uyanık süre" oluyor. | Düzeltme turu 1 |
| T016B-D3 | DÜŞÜK | 5 sn yeniden çaldırma sınırı oda açıkken uygulanmıyor; çalma, kullanıcı reddetse bile açık daveti kapatıyor. | Düzeltme turu 1 |
| T016B-D4 | DÜŞÜK | Mutasyon boşlukları (çalarken ikinci bacak; taşıma katmanında `CallAccepted` kapıları). | Düzeltme turu 1 |
| T016B-D5 | DÜŞÜK | Arayüz: "Kabul et" taşınan klavye odağıyla yanlışlıkla tetiklenebilir; açıklama STUN'un açılışta/ağ değişiminde sorulduğunu söylemiyor; "arayınca çalar" fazla vaat. | Düzeltme turu 1 |
| T016B-D6 | DÜŞÜK | Kanıtsız duyurulan/davet adresleri hâlâ saklanıyor ve kullanıcının başlattığı aramada deneniyor (yoklanmıyor, başa geçmiyor). | Kabul edilen kalan risk (SECURITY.md'de). |

Süreç notu (inceleyici sordu): T016-B'nin `sv-core` değişiklikleri entegratör onaylıdır (görev özetinde tek tek sayıldı: `Ringing`, `AcceptCall/RejectCall`, `CallAccepted` 0x0B, `RING`, `PROTOCOL_MINOR = 2`, `standby` ayarı, yeni kapanış nedenleri). Yetkili dosya listesi görev dosyasına işlenmedi — eksiklik Fable'da.

### Düzeltme turu 1 (2026-12-15) — `2aaa765` (birleştirme `7104e73`)

Yazarın bildirdiği (Linux, loopback): `fmt` 0, `check`, `clippy` 0, release derleme 0; `cargo test --workspace --locked` üç koşu: biri 948 geçti / **1 kaldı** (`sv-tools` `local_fake_call_with_ns_chain_reaches_b`, yük altında `played=72` < 80; tek başına 3/3 geçti; oturum kodu kullanmıyor — T008-B1 testinin yüke duyarlılığı olarak ayrıca soruldu), ikisi 990 geçti / 0 kaldı; yeni testler 10×; eşzamanlı arama 20/20; STUN testleri yük altında 20/20; 13 mutasyon (12 yakalandı, 1 eşdeğer). `deny`/`audit`, fuzz, Windows/macOS hedefli clippy ÇALIŞTIRILMADI; `app.rs`/`ui.rs` Linux'ta derlenmedi.

- **Y1 nedeni (kanıtlı mekanizma):** ikinci bir sorgu yok; yanıt 500 ms'den geç gelince **aynı** STUN sorgusunun yeniden gönderimi. Sahte sunucunun ilk yanıtı 800 ms geciktirilince hata Linux'ta birebir üretildi. Windows koşucusundaki gecikmenin kendisi DOĞRULANMADI. Test artık kuralın kendisini sınıyor (tek sorgu, tek işlem kimliği, ham gönderim ≤ yeniden gönderim sınırı). Windows test adımı `--no-fail-fast`.
- **O1:** eşleşmiş gelen bağlantı (bizim başlatmadığımız) karşının yeteneği ne olursa olsun yerelde çalar; eski sürümlü eşe `CallAccepted` gönderilmez, kabulümüzden önce ses alınmaz/gönderilmez/çalınmaz. Boşta hazır beklemede eski sürümlü eş "meşgul" alır (çalmaz). Yan etki: eski sürümlü taraf, biz kabul edene kadar (en çok 45 sn) kendi ekranında sessiz bir "Bağlı" görür.
- **O2:** taşımada kanıt zamanı 0 → güncellemeden sonra hazır bekleme ilk normal aramadan sonra çalışır.
- **D1, D2, D3(a), D4, D5:** düzeltildi. **D3(b) YAPILMADI:** arama çalınca açık oda hâlâ kapanıyor (geri dönüş `sv-core` geçişi gerektirir) — inceleyiciye soruldu.

### İnceleme 2 (2026-12-15) — `6517aec..2aaa765` — ACCEPT → **T016-B ACCEPTED (kısmi)**

Bağımsız inceleyici (yazardan ve ilk inceleyiciden ayrı ajan). KRİTİK/YÜKSEK/ORTA yok. Linux (4 çekirdekli VM): `fmt`/`check`/`clippy` 0; `cargo test --workspace --locked` iki kez 990 geçti / 0 kaldı / 9 yok sayıldı (ikincisi CPU yükü altında); yeni testler 10× (190/190); eşzamanlı arama 20/20; release derleme 0; `cargo deny check` ok; `cargo audit` 421 crate, açık yok; 20 mutasyon (15 yakalandı, 3 eşdeğer, 2 gerçek test boşluğu). Fuzz ÇALIŞTIRILMADI. `app.rs`/`ui.rs` yalnız okundu (CI derledi).

CI 49459152388 (`7104e73`), üç iş başarılı. **Windows:** 1009 geçti / 0 kaldı / 11 yok sayıldı (`--no-fail-fast`); iki STUN testi geçti; çağrı adımları (varsayılan, light, strong, adapt) hepsi 2/2 CLEAN. **macOS arm64:** 1055 geçti / 0 kaldı / 14 yok sayıldı; çağrı adımları (varsayılan, light, strong) 2/2 CLEAN; tekrar döngüleri 20/20 ve 20/20; uygulama paketi üretildi.

Kapananlar: **Y1** (ham gönderimin iki çağıranı ve STUN sorgusunun üç kaynağı tek tek izlendi; "tek sorgu + tek işlem kimliği" kuralı sınanıyor; Windows'taki gerçek gecikme DOĞRULANMADI ama CI yeşil), **O1** (sesin başlayabildiği her yol izlendi: yalnız kendi komutumuz — eşleşmiş arama, kabul, ilk eşleşme akışı — ya da önceden kabul edilmiş görüşmenin bacak yenilemesi; denenen 8 atlatma yolu sonuç vermedi), **O2**, **D2**, **D3(a)**, **D4**, **D5**.

"Kısmi" gerekçesi: iki evde elle deneme yapılmadı (gerçek modemde 20 sn'lik yoklama yeter mi; boşta beklerken çalıyor mu; karışık sürümler; pencere dikkat isteği; macOS'ta uykudan dönüş); **bip sesi ve adres kodu yok** (T016-C). Ertelenen DÜŞÜK bulgular → T016-C:

| No | Bulgu | Gerekçe |
|---|---|---|
| T016B-D1 (kısmi) | Gelecek tarihli kanıt zamanı diskte öyle kalıyor; her yeniden başlatma 14 günlük yoklamayı yeniden kuruyor. | Yalnız sistem saati yanlışken oluşur; hacim çok küçük, yansıtma yok. T016-C: gelecekteki kanıtı kanıtsız say ya da kırpılmış değeri yaz + yeniden başlatma testi. |
| T016B-D3(b) | Gelen arama açık odayı kapatıyor (reddedilse de). | `sv-core` geçişi gerektirir; eş 5 sn'de en çok bir kez yapabilir. T016-C'de değerlendirilecek. |
| T016B-D7 | "Hazır bekle" açıklaması ağ değişiminde/uykudan dönüşte STUN sorulduğunu söylüyor; bu olaylar yalnız Windows'ta üretiliyor (macOS'ta sorgu yapılmıyor). Fazla beyan — gizlilik açısından güvenli yön. | T017/T019 metin tablosunda platforma göre. |
| T016B-D8 | Test boşluğu: gelen RING aramada, karşının `CallAccepted`'ı gelmeden yerel kabulün yetmediği sınanmıyor. | T016-C'de test eklenecek. |
| T016B-D6 | (önceki) kanıtsız duyurulan adresler saklanıyor ve kullanıcının aramasında deneniyor. | Kabul edilen kalan risk. |

## T008-B1 — `Güçlü` gürültü engelleme kipi — `main-ns-ui`

Uygulama `fbf994e` (birleştirme `c48a54c`). Yazarın bildirdiği (Linux, bulut VM, yapay sinyal — gerçek dinleme ÇALIŞTIRILMADI): 912 test geçti; sessiz aralarda tıkırtı Hafif'e göre 25–31 dB düşük, konuşma sırasında 0–3 dB; gecikme üç kipte de 334 örnek.

Entegratör notları (inceleme sonucundan bağımsız kayıt):
- **İşlemci yükü:** kip geçişi pürüzsüz olsun diye iki motor her blokta, her kipte çalışıyor; 10 ms'lik blok başına ortanca ~45 µs → ~88 µs (bulut Xeon 2.1 GHz; gerçek donanımda ÖLÇÜLMEDİ). İnceleyiciden görüş istendi.
- **Eski sürüme dönüş:** ayar dosyasında `ns_mode = "Strong"` varken bu değişiklikten ÖNCEKİ bir sürüm açılırsa dosyanın tamamını reddedip varsayılanlara döner (bas-konuş ve kısayollar kapalı, mikrofon hep açık). Yeni sürüm bilinmeyen değeri `Light` olarak yükler. Yayın notuna yazılacak.

### İnceleme 1 (2026-12-14) — `d97fecc..fbf994e` — FIX_REQUIRED (1 YÜKSEK)

Bağımsız inceleyici (yazardan ayrı ajan). Linux'ta (bulut Xeon 2.1 GHz, 4 vCPU): `fmt`/`check`/`clippy -D warnings` 0; `cargo test --workspace --locked` iki kez 912 geçti / 0 kaldı / 9 yok sayıldı; release derleme 0; `cargo deny check` ok; `cargo audit` 421 crate, açık yok; `call --ns strong --expect-clean` 2/2 CLEAN; 14 mutasyon (3 gerçek test boşluğu, 1 eşdeğer). Windows/macOS CI inceleme sırasında ÇALIŞTIRILMADI (henüz push edilmemişti; sonradan koşan CI 49417174035 (`c48a54c`): Windows, macOS arm64 ve supply-chain işlerinin üçü de başarılı — ayrıntılı sayılar okunmadı). `ui.rs` Linux'ta derlenmiyor: yalnız okundu. Gerçek konuşma, gerçek klavye/fare, dinleme: ÇALIŞTIRILMADI.

Gerçek zaman kuralları, sıfır ek gecikme, bit-birebir uç noktalar, tıkırtısız geçiş, sessize alma/gizlilik, bağımlılık kuralları: karşılandı (inceleyici sonora-agc2 kaynağını okudu: VAD sıfırlama yolu ayırma/kilit/log içermiyor). Blok süresi (µs, p50/p99/en çok): Hafif 8.4/18.8/157.7; Güçlü 41.6/84.5/1062 (en çok değerler büyük olasılıkla VM zamanlaması — DOĞRULANMADI).

| No | Önem | Bulgu | Karar |
|---|---|---|---|
| T008B-Y1 | YÜKSEK | Kapı, duraklamadan sonraki kelimenin ilk 5–10 ms'sini çoğu hizalamada −24 dB tabana indiriyor; kelime başındaki ötümsüz ünsüz (yapay "s/f") 21–24 dB kayboluyor. Yazarın testi bunu göremiyor (başlangıçlar hep blok sınırında, ölçü 30 ms enerji). Arayüzdeki "çok hafif yumuşatabilir" ifadesi ölçümle uyuşmuyor. | Düzeltme turu 1: önce dürüst ölçüm, sonra çare seçenekleri ölçülecek (sığ taban; enerjiyle geçici açma; yalnız Güçlü yolunda ek ileri bakış); seçimi entegratör tablo üzerinden yapacak. Metin, sayılara göre sonra düzeltilecek. |
| T008B-O1 | ORTA | Eski sürüme dönüşte `ns_mode = "Strong"` dosyanın tamamını geçersiz kılıyor → varsayılanlar (açık mikrofon). | Düzeltme turu 1: Güçlü ayrı bir alanda saklanacak, eski sürüm Hafif görecek. |
| T008B-D1 | DÜŞÜK | Bilinmeyen kip değeri sessizce `Light` oluyor, yükleme notu `Ok` kalıyor. | Düzeltme turu 1 (küçükse) |
| T008B-D2 | DÜŞÜK | Mutasyonla bulunan test boşlukları (geçiş yolundaki sonlu-değer denetimi, kapı sıfırlama, VAD yolu NaN süzme, Güçlü durum bildirimi). | Düzeltme turu 1 |
| T008B-D3 | DÜŞÜK | "Klavye ve fare sesini kısar" iddiası yalnız yapay tıkırtıya dayanıyor. | T008-GC'de gerçek klavye/fare ile dinlenene kadar DOĞRULANMADI |

İşlemci yükü kararı (entegratör, inceleyici görüşüyle): iki motor sıcak tutulacak — yalnız seçilince kurmak, geçişten sonraki ilk kelimeleri keser ve mikrofon testindeki karşılaştırmayı haksız kılar (doğal ses 1. öncelik). Maliyet ≈ bir çekirdeğin %0,5'i; oyun FPS'ine etkisi ÖLÇÜLMEDİ. Koşul: T008-GC'de gerçek Windows PC'de oyun açıkken p99/en çok kaydedilecek; maliyet görülürse yeniden değerlendirilecek.

### Düzeltme turu 1 (2026-12-15) — `f3e83b4` (birleştirme `22153a5`)

Yazarın bildirdiği (Linux, bulut VM, yapay sinyal): `fmt` 0, `clippy` 0, `cargo test --workspace --locked` iki kez 934 geçti / 0 kaldı, release derleme 0, `call --ns strong|light|raw --expect-clean` CLEAN, 13 mutasyon yakalandı; `deny`/`audit` ÇALIŞTIRILMADI (Cargo değişmedi). Y1: +480 örnek ileri bakış + süreklilik denetimli geçici açma (ADR-005 Ek D düzeltme); ölçülen kelime başı kaybı ≈ 0 dB (−35 dBFS'te en kötü 9.8 dB), tıkırtı ≈ 25 dB, sızan 0/21. O1: Güçlü `ns_mode = "Light"` + `ns_strong = true` olarak saklanıyor. D1: bilinmeyen kip → `Sanitized`. D2: testler eklendi. Gecikme kipe göre bildiriliyor (334/334/814); sessizden çıkış beklemesi buna uyuyor.

| No | Önem | Bulgu | Karar |
|---|---|---|---|
| T008B-CI | ORTA (ön değerlendirme; inceleme 2'de T008B-O3 olarak değerlendirildi) | CI 49425315692'de (eski Güçlü motoru, `b64e295`) macOS arm64 `call --ns strong --expect-clean` 3 denemede 1 CLEAN (deadline_miss 1–2); bir önceki koşu (`c48a54c`, aynı motor) yeşildi, Windows 2/2 CLEAN. Koşucu zamanlaması mı, Güçlü yolunun macOS'taki gerçek maliyeti mi — DOĞRULANMADI. | İnceleme 2'den kanıta dayalı görüş istendi; `22153a5` CI sonucu beklenecek. |

### İnceleme 2 (2026-12-15) — `60eddcd..f3e83b4` — FIX_REQUIRED (1 yeni YÜKSEK) — bu görevde 2. başarısız inceleme

Bağımsız inceleyici (yazardan ve ilk inceleyiciden ayrı ajan). Linux (bulut VM, 4 vCPU): `fmt`/`check`/`clippy` 0; `cargo test --workspace --locked` iki kez 934 geçti / 0 kaldı / 9 yok sayıldı; release derleme 0; `call --ns strong --expect-clean` 2/2 CLEAN; 18 mutasyon (15 yakalandı, 3 kaldı). `deny`/`audit` yerelde ÇALIŞTIRILMADI (bağımlılık değişmedi; CI supply-chain başarılı). CI 49432734102 (`22153a5`): **Windows başarılı** — 953 geçti / 0 kaldı, çağrı adımları (varsayılan, light, strong, adapt) 2/2 CLEAN; **macOS arm64 başarılı** — 999 geçti / 0 kaldı, varsayılan çağrı 2/2 CLEAN, strong 2/2 CLEAN (a.tx en çok 6014 / 1888 µs). Gerçek konuşma, gerçek klavye/fare, dinleme, eski ikilinin yeni dosyayı okuması: ÇALIŞTIRILMADI.

Kapananlar: T008B-Y1 (kapsamı içinde: ünlü başlangıçları her hizalamada, −20 dBFS ötümsüz/patlamalı), T008B-O1 (eski sürüm dosyayı Hafif olarak okur), T008B-D1, T008B-D2 (büyük ölçüde). Gerçek zaman kuralları ve sessize alma güvencesi (324 durumluk kip-değiştirme taraması) karşılandı; kip geçişi adım oranı en çok 1.09, seviye çukuru en çok 2.8 dB.

| No | Önem | Bulgu | Karar |
|---|---|---|---|
| T008B-Y3 | YÜKSEK | Sessiz odada tıkırtılar yeni "geçici açma"dan sızıyor: −70 dBFS gürültü tabanında tek tık 19/73, çift tık 31/73 (taban −60: 2/73 ve 6/73; −50: 0). 10 ms'den uzun süren her konuşma-dışı ses (30 ms çınlayan tık, 20–50 ms gürültü patlaması) ~50 ms boyunca neredeyse tam seviyede geçiyor. ADR tablosundaki "sızan yok" yalnız −50 dBFS tabanda doğru. | Düzeltme turu 2: süreklilik denetimi tabandan bağımsız olacak; geçici açma yalnız ara kazanca kadar, tam açma yalnız konuşma algılayıcı onayıyla; seçim kuralı sayıyla verildi (tüm tabanlarda tek/çift tık olayların ≥ %95'inde Hafif'ten ≥ 12 dB kısık, hiçbir zaman < 8 dB; bunu sağlayanlar içinde ötümsüz başlangıç kaybı en az olan; hiçbiri sağlamazsa geçici açma tamamen kaldırılır). |
| T008B-O2 | ORTA | Zayıf/yavaş kelime başları hâlâ kısılıyor (50 ms'de yükselen −35/−45 dBFS başlangıcın ilk 5–10 ms'si 24 dB; 30 ms penceresinde 0.1–0.5 dB; gürültüye yakın seviyedeki ötümsüz/patlamalı başlangıç ve soluklu "h" kayboluyor). | Sınır olarak kabul; koşullarıyla ADR/modül belgesi ve arayüz metnine yazılacak (tur 2 ölçümleriyle). |
| T008B-O3 | ORTA | macOS CI'daki Güçlü çağrı kalması: kanıt, iş parçacıklarının aynı anda takıldığını (koşucu zamanlaması) ve Güçlü kodu hiç çalıştırmayan iş parçacıklarının da kaçırdığını gösteriyor; Güçlü'ye özgü takılma kanıtı yok. Ama macOS'ta `--ns light` adımı olmadığı için DSP zincirinin maliyeti kipten ayrılamıyor (macOS a.tx p50 ≤ 1024 µs; zincirsiz ≤ 256 µs) — bu maliyet varsayılan Hafif için de geçerli. İlk kullanım/ısınma etkisi DOĞRULANMADI. | Tur 2: macOS'a `--ns light` adımı; `call` özeti en uzun çerçevenin sırasını yazacak. Gerçek M1'de ölçüm: T008-GC. |
| T008B-D4 | DÜŞÜK | Bilinmeyen kip için gösterilen uyarı bas-konuş/kısayoldan söz ediyor. | T016-B birleşince küçük metin düzeltmesi (sv-app şu an başka yazarda). |
| T008B-D5 | DÜŞÜK | Üç mutasyon yakalanmıyor (sürekli tetik, sıfırlamada gecikme hattı, giriş kırpma). | Tur 2 |
| T008B-D6 | DÜŞÜK | Arayüz ipucu Y3/O2 ışığında eksik. | Tur 2 sayılarıyla, T016-B birleşince. |

**Not (süreç):** bu, T008-B1'in ikinci başarısız incelemesi. Üçüncüsü olursa kör döngü yerine engel + çözüm planı yazılacak (olası plan: geçici açmayı kaldırıp salt ileri bakışlı kipi "deneysel" etiketiyle kullanıcının gerçek dinlemesine sunmak).

### Düzeltme turu 2 (2026-12-15) — `64da97c` (birleştirme `64d25f0`)

Yazarın bildirdiği (Linux, bulut VM, yapay sinyal; tohum 7/11/13/17): `fmt` 0, `clippy` 0, `cargo test --workspace --locked` iki kez 944 geçti / 0 kaldı, release derleme 0, `call --ns strong` 2/2 ve `--ns light` CLEAN. `deny`/`audit` ÇALIŞTIRILMADI (Cargo değişmedi). Seçim kuralı uygulandı; kazanan: +480 örnek ileri bakış, geçici açma yalnız **−6 dB**'e kadar, tam açma yalnız konuşma algılayıcı onayıyla, tabandan bağımsız süreklilik denetimi.

Ölçülen (Hafif'e göre): sessiz aradaki tek/çift/çınlayan tıklar her tabanda (−50/−60/−70 dBFS) ≥ 24 dB kısık — bir istisna: tohum 17'de −70 dBFS'te bir çift tık konuşma algılayıcının kendisini tetikledi ve **bütün** seçeneklerde (ileri bakışsız A ve geçici açmasız D dahil) 2.3–3.3 dB ile geçti. Kalan sınırlar: yazma patlaması −70 dBFS'te 64 olayda 1 kez yalnız ≈ 12–14 dB; 20–50 ms'lik patlamalar ve 30 ms'lik çınlamalar yalnız ≈ 6–7 dB kısılıyor; ötümlü başlangıç ≈ 0 dB; ötümsüz başlangıç −20 dBFS'te ≈ 6 dB, −35 dBFS'te ≈ 15–18 dB; soluklu "h" ≈ 12 dB; 50 ms'de yükselen kısık başlangıcın ilk 10 ms'si ≈ 24 dB.

Entegratör kararı: tık ölçütü, **konuşma algılayıcının kendisinin tetiklendiği olaylar ayrı sayılarak** uygulanır (bu olay geçici açmadan değil algılayıcıdan kaynaklanıyor ve hiçbir seçenekte düzelmiyor; sınır olarak belgelenir). `call` özeti artık en uzun çerçevenin ~100 ms'lik penceresini ve yavaş çerçeve sayılarını yazıyor (kesin çerçeve sırası `sv-core` değişikliği gerektirir — ertelendi); macOS CI'a `--ns light` adımı eklendi (T008B-O3 için).

### İnceleme 3 (2026-12-15) — `3009e85..64da97c` — ACCEPT → **T008-B1 ACCEPTED (kısmi)**

Bağımsız inceleyici (yazardan ve önceki iki inceleyiciden ayrı ajan); entegratörün yazılı ölçütleri C1–C5'e göre değerlendirdi. KRİTİK/YÜKSEK yok. Linux (bulut VM, Xeon 2.3 GHz, 4 vCPU): `fmt`/`check`/`clippy` 0; `cargo test --workspace --locked` iki kez 944 geçti / 0 kaldı / 9 yok sayıldı; release derleme 0; `call --ns strong` 2/2 ve `--ns light` CLEAN; 14 mutasyon (13 yakalandı; R3/R8/R11 yakalandı). `deny`/`audit` yerelde ÇALIŞTIRILMADI (Cargo değişmedi; CI supply-chain başarılı).

CI 49451437089 (`64d25f0`), üç iş de başarılı. **Windows:** 996 geçti / 0 kaldı / 11 yok sayıldı; çağrı: varsayılan 2/2, `--ns light` 2/3 CLEAN (ilk deneme DIRTY: deadline_miss 0, açılışta 1 render underrun + 1 canlılık zaman aşımı), `--ns strong` 2/2, `--adapt` 2/2. **macOS arm64:** 1042 geçti / 0 kaldı / 14 yok sayıldı; varsayılan 2/2, light 2/2, strong 2/2 CLEAN. Hiçbir denemede ≥ 4096 µs çerçeve yok. (T016-B'nin önceki koşuda Windows'ta kalan STUN sayım testi bu koşuda iki platformda da geçti → oynak.)

İnceleyicinin kendi ölçümü (kendi üreteçleri + inceleme 2'de sızan biçimler; 7 yeni tohum; koşul başına 240–320 olay; yapay sinyal): **C1** tek/çift tık −50/−60/−70 dBFS'te olayların %100'ünde ≥ 24 dB kısık, konuşma algılayıcının tetiklediği tık 0; çınlayan tık ≥ 24 dB (tur 1 motoru aynı ölçümde sızıyor → ölçüm kör değil). **C2** ötümlü başlangıç ilk 10 ms ortanca 0.00–0.95 dB. **C4** yeni kodda ayırma/kilit/log/sistem çağrısı yok; gecikme 334/334/814. **C5** karşılandı.

**T008B-O3 kanıtı (macOS maliyeti):** macOS koşucusunda a.tx p50 varsayılan (zincirsiz) ≤ 512 µs → Hafif ≤ 2048 µs → Güçlü ≤ 2048 µs (aynı kova; yalnız en çok değer 1.5–2 kat). Yani maliyet Güçlü'ye özgü değil, herkesin kullandığı DSP zincirinin arm64 koşucusundaki maliyeti. Windows koşucusunda Hafif/Güçlü ≤ 512 µs. Gerçek M1'de ÖLÇÜLMEDİ (T008-GC). T008B-O3 "Güçlü'ye özgü takılma yok" olarak kapandı; arm64'te zincir maliyetinin nedeni açık soru olarak kaldı (T008B-D9).

"Kısmi" gerekçesi: gerçek konuşma, gerçek klavye/fare, dinleme, gerçek M1 ve oyun açıkken Windows ölçümü yapılmadı (T008-GC). Ertelenen bulgular:

| No | Önem | Bulgu | Gerekçe / ne zaman |
|---|---|---|---|
| T008B-O4 | ORTA | Modül belgesindeki sınırlar kuyrukları eksik söylüyor: patlamalı başlangıçların −60/−70 tabanda %22–23'ü > 12 dB kaybediyor; tıktan ≤ 10 ms sonra gelen **ötümsüz** başlangıcın %23–58'i > 12 dB kaybediyor ("tıktan sonra gelen kelime etkilenmez" yalnız ötümlüde doğru); yazma patlamasında en kötü 11.2 dB. | Yalnız belge/metin; davranış ölçütleri karşılıyor. T016-B düzeltmesi birleşince küçük "T008-B1 metin" işi (modül belgesi + arayüz ipucu + T008B-D4 uyarısı). ADR'ye bu commit'te yazıldı. |
| T008B-O5 | ORTA | Dalgalanan gürültü (±6…±15 dB) geçici açmayı dakikada 27–232 kez tetikliyor; duraklamalarda artık gürültü ~−58 dBFS'e çıkabiliyor (geçici açmasız −75). ±3 dB'de etki yok. Tur 1'den iyi; belgelenmemiş. | Sınır olarak belgelenecek (aynı metin işi); dinleme listesine "duraklamalarda gürültü soluması" eklendi. İsteğe bağlı çare (açma sıklığı sınırı) dinlemeye göre. |
| T008B-D7 | DÜŞÜK | Yavaş yükselen ünlülerin %28'inde −6 → 0 dB basamağı ünlünün içine düşüyor (1 ms'lik rampa). Duyulur mu — ÖLÇÜLMEDİ. | Dinleme testi. |
| T008B-D8 | DÜŞÜK | `call` yardımı "~100 ms pencere" diyor; ilk pencere 1 sn'lik ısınmanın tamamı. Bir mutasyon yakalanmıyor (ikinci başlangıç geçici pencereyi uzatır); sessiz oda testi 30 ms'lik çift tıkı atlıyor. | Aynı metin/test işi. |
| T008B-D9 | DÜŞÜK | arm64 koşucusunda DSP zinciri Windows koşucusuna göre ~4 kat pahalı görünüyor; neden bilinmiyor. | Gerçek M1 ölçümünden sonra; gerekirse ayrı araştırma. |
| T008B-D3/D4/D6 | DÜŞÜK | (önceki turlardan) klavye/fare iddiası gerçek cihazda doğrulanmadı; bilinmeyen kip uyarı metni; arayüz ipucu. | T008-GC / metin işi. |

### Metin işi (2026-12-15) — `6db4904` — inceleme: ACCEPT

T008B-O4, O5, D4, D6, D8 için: modül belgesindeki sınırlar ortanca + kuyruk olarak yeniden yazıldı (inceleme 3 sayıları), "gürültü soluması" sınırı eklendi; arayüz ipucu sınırlarıyla yeniden yazıldı; bilinmeyen kip kendi uyarısını gösteriyor (`LoadNote::NsModeReset`); iki test boşluğu kapandı; `call` yardım metni düzeltildi. Ayrıca `local_fake_call_with_ns_chain_reaches_b` testi makine hızından bağımsız yapıldı (B, A'nın gönderdiğinin ≥ %80'ini çalmalı; A en az 50 çerçeve göndermeli; zincirin takılı olduğu özet satırından denetleniyor) — eski eşik (`played > 80`) yük altında oynaktı ve sesin yarısı kaybolsa bile geçiyordu. Yazarın bildirdiği (Linux): `fmt` 0, `clippy` 0, 991 geçti / 0 kaldı, release derleme 0, yük altında 10/10. Motor davranışı değişmedi.

**Bağımsız inceleme (2026-12-15, yazardan ayrı `sv-reviewer`): ACCEPT.** Kritik/yüksek yok; 1 orta + 4 düşük, hepsi belge/araç metni. T008B-O4, O5, D4, D6, D8 kapandı.

İncelemecinin bildirdiği (Linux bulut VM, 4 vCPU; gerçek cihaz değil): `fmt` 0; `clippy -D warnings` 0; `cargo test --workspace --locked` iki kez 991 geçti / 0 kaldı / 9 yok sayıldı; release derleme 0; release `call --ns strong|light --expect-clean` 4/4 CLEAN. `strong.rs` farkı yalnız `//!` satırları (yorumlar çıkarılınca kod aynı). İki mutasyon (geçici pencerenin uzamaması; pencerenin birikmesi) yalnız yeni testle yakalandı; 30 ms çift tık üç zeminde de sınanıyor ve tur 1 motoruna karşı kalıyor. `call` testi: zincir takılmazsa, %50 kayıpta ve A hiç göndermezse kalıyor; yük altında 10/10. `LoadNote::NsModeReset` kullanımlarının hepsi denetlendi. CI 49464405159 (`b803095`, `2dec348`'i içerir): Windows 1002/0, macOS 1015/0, supply-chain yeşil; çağrı adımları 2/2 CLEAN. `cargo deny`/`cargo audit` yerelde ÇALIŞTIRILMADI (Cargo değişmedi; CI'da geçti). Gerçek konuşma/klavye dinlemesi, gerçek Windows/M1: ÇALIŞTIRILMADI. `sv-app`'in platforma özgü dosyaları yalnız okundu; CI derledi.

Yöntem notu: mutasyonlar ortak `CARGO_TARGET_DIR` ile koşulursa cargo değişmemiş derlemeyi yeniden kullanıp mutantı "hayatta" gösterebiliyor; bundan sonra her mutant kendi hedef dizininde koşulur.

| No | Önem | Bulgu | Karar |
|---|---|---|---|
| T008B-O6 | ORTA (yalnız belge) | `strong.rs:68` "−35 dBFS sessiz ünsüz, −50 zemin: ≈15–18 dB" — bölüm başlığı "ilk 10 ms" diyor; ilk 10 ms'de ölçülen kayıp ≈24 dB (VAD onayına kadar tam kapalı), 15–18 dB 60/28 ms penceresinin değeri. Aynı sayı bu dosyada ve ADR-005 Ek D'de de geçiyor. −60/−70 zeminde patlamalı kuyruğu (12,7 / 24 dB) yazılmamış. | Ertelendi: bir sonraki metin geçişinde (T017/T019 ile) düzeltilecek; davranış değişmiyor. |
| T008B-D10 | DÜŞÜK | Modül belgesindeki bazı "R3" sayıları (20 ms atak p90, −50 zeminde %7, 15 ms'de %0–1, soluma frekansları) depoda başka yerde kayıtlı değil; sonradan denetlenemez. | Aynı metin geçişinde: ya tablo buraya eklenir ya sayılar çıkarılır. |
| T008B-D11 | DÜŞÜK | Güçlü ipucu "gürültü solumasını" ve kelimeden hemen önceki tıkı anmıyor. | T008-GC dinleme testinden sonra karar. |
| T008B-D12 | DÜŞÜK | `call` özetindeki `noise_suppressor_attached=true` "çalışıyor" değil "gönderildi" demek; yardım metninde satır anlatılmıyor. | Aynı metin geçişinde. |
| T008B-D13 | DÜŞÜK | İki belge satırı 100 karakteri aşıyor. | Aynı metin geçişinde. |

Süreç notu: bu işin kapsamı (`sv-platform/src/settings_store.rs`, `call.rs` testleri) görev dosyasının "Yetkili dosyalar" listesinde yoktu; entegratör onayıyla verildi (bu kayıt o onayın yazılı hâlidir).


## T016-C — bip sesi + adres kodu + ertelenen düşükler

### Uygulama (2026-12-15) — `e4ee59d` (birleştirme `a260258`)

Yazarın bildirdiği (yalnız Linux bulut VM; gerçek cihaz değil): `fmt` 0; `check` 0; `clippy -D warnings` 0; testler disk dolduğu için `--workspace` yerine **sandık sandık** koşuldu (sapma): iki kez 1021 geçti / 0 kaldı / 8 yok sayıldı; release derleme 0; `cargo deny --offline check` ve `cargo audit --no-fetch` temiz (önbellekteki veritabanıyla); fuzz `response_code` 66 sn, çökme yok; 13 mutasyondan 12'si yakalandı, 1'i (M1b) yazara göre eşdeğer. `sv-app`'in Windows/macOS derlemesi (`app.rs`, `ui.rs`) ÇALIŞTIRILMADI — yalnız CI derler. Bip sesinin duyulması, simge durumundayken yinelenmesi, iki PC'de adres kodu: ÇALIŞTIRILMADI.

Entegratör notları:
- Sapma kabul edildi: macOS'ta `NSBeep()` sv-platform yerine sv-app'ten çağrılıyor (sv-platform'a yeni bağımlılık kenarı eklememek için).
- Cargo: yalnız özellik bayrakları (`Win32_System_Diagnostics_Debug`, `NSGraphics`); `Cargo.lock` değişmedi (`cargo metadata --locked --offline` geçti).
- sv-core: `Ringing{incoming:true} → Listening` geçişi ve `CreateAddressCode` / `UseAddressCode` komutları (önceden onaylı). Protokol/tel değişikliği yok.
- Açık: `fuzz/Cargo.lock` bu dalda eski (T015-B macOS paketleri eksik; `--locked` fuzz derlemesi kalıyor) — ayrı entegratör işi. `fuzz/README.md` tablosu adres kodunu anmıyor.
- Adres kodu kimlik doğrulamasız: sahte kod, kullanıcının başlattığı tek aramada en çok 16 bağlantı denemesi yaptırabilir; kimliği yine sabitlenmiş anahtar belirler. Kod, davetle aynı aday kümesini (elle girilen ek adresler dahil) içerir.

### İnceleme 1 (2026-12-15, yazardan ayrı `sv-reviewer`): FIX_REQUIRED

İncelemecinin bildirdiği (Linux bulut VM, 4 vCPU): `fmt` 0; `check` 0; `clippy -D warnings` 0 (Linux `app.rs`'i görmez); `cargo test --workspace --locked` iki kez 1024 geçti / 0 kaldı / 9 yok sayıldı; release derleme 0; `cargo deny --offline check` ve `cargo audit --no-fetch` temiz (çevrimdışı). 19 mutasyon: 13 yakalandı, 3 eşdeğer (yazarın M1b'si dahil), 1 test boşluğu (D1 aşağıda), 1 sonuçsuz, 1 geçersiz koşu yinelendi. Ayrıştırıcıya 3.000.000 rastgele girdi: çökme yok (cargo-fuzz bu ortamda ÇALIŞTIRILMADI).

**CI 49473566298 (`a260258`): KIRMIZI.** Windows ve macOS'ta `clippy` kaldı (aşağıda Y1). Testler: Windows 1042 geçti / 0 kaldı; macOS 1089 geçti / 0 kaldı; release derlemeler geçti. Windows çağrı adımları clippy'den sonra **atlandı** (bu baş için doğrulanmadı); macOS çağrı adımları: varsayılan 2/2, hafif 2/3, güçlü 2/2 CLEAN. Supply-chain yeşil.

Güvenlik denetimi (kod okuma + mutasyon): adres kodu ve içindeki adresler hiçbir log/Debug çıktısında yok; yapıştırılan adresler yalnız bellekte, kanıtlanmadan saklanmıyor/yoklanmıyor; her deneme sabitlenmiş anahtar denetiminden ve çalma kapısından geçiyor; onay yokken kod üretmek hiçbir paket göndermiyor, onay varken tam 1 sorgu; kod davetten fazlasını sızdırmıyor; bip yalnız arayüz iş parçacığında ve yalnız gelen arama çalarken. D1/D3(b)/D7/D8 belirtildiği gibi; değişen eski test beklentileri davranış değişikliğiyle gerekçeli.

| No | Önem | Bulgu | Karar |
|---|---|---|---|
| T016C-Y1 | YÜKSEK | `vm/beep.rs:40` `BeepTimer::ringing()` yalnız testlerde kullanılıyor → Windows/macOS `clippy -D warnings` kalıyor; Windows çağrı adımları atlandı. | Düzeltme turu 1. |
| T016C-O1 | ORTA | Görev metni "en çok 2 ek hedef" diyor; uygulama 2 genel + 2 diğer = 4 hedef, 4 tur (yapıştırma başına en çok 16 deneme). | Entegratör kararı: 2 genel + 2 diğer **kabul** (aynı evdeki kullanım yerel adres ister); görev dosyası ve SECURITY.md güncellendi. Kod değişmez. |
| T016C-D1 | DÜŞÜK | `use_address_code` içindeki kendi-adres süzgeci testsiz (karışık kod). | Düzeltme turu 1 (test). |
| T016C-D2 | DÜŞÜK | Pencere simge durumunda/tepsideyken bipin 3 sn'de bir yinelendiği doğrulanmadı. | T016-GC elle test listesine eklendi. |
| T016C-D3 | DÜŞÜK | Sistem saati açılışta 300 sn'den fazla gerideyse doğru tarihli kanıtlar kalıcı olarak "kanıtsız" yazılır; hazır bekleme bir sonraki başarılı görüşmeye kadar yoklamaz. | Bilinçli (güvenli yön); SECURITY.md'ye yazıldı. |
| T016C-D4 | DÜŞÜK (süreç) | T016-C için yetkili dosya listesi ve sv-core onayları depoda yazılı değildi. | Yukarıdaki "Entegratör notları" + görev dosyası eki. |

### Düzeltme turu 1 (2026-12-15) — `da77f09` (birleştirme `4b03fb7`)

T016C-Y1: `BeepTimer::ringing()` kaldırıldı; testler `BeepTimer::new()` eşitliği ve `wake_after` ile denetliyor. T016C-D1: `own_address_in_mixed_code_is_never_dialed` testi eklendi (incelemecinin hayatta kalan mutasyonu artık yakalanıyor — yazarın bildirimi). Yazar, farktaki her yeni öğenin çağrı yerlerini okuyarak aynı türden başka ölü kod bulmadığını bildirdi. Yazarın bildirdiği (Linux): `fmt` 0; `clippy -D warnings` 0; testler 670 + 353 = 1023 geçti / 0 kaldı (iki parça hâlinde); release derleme 0. `sv-app`'in Windows/macOS `clippy`'si yerelde ÇALIŞTIRILMADI (C araç zinciri yok) — hatanın düzeldiğini yalnız CI gösterecek.

### İnceleme 2 (2026-12-15, yazardan ayrı `sv-reviewer`): ACCEPT

Kritik/yüksek/orta açık bulgu yok. Fark yalnız iddia edilen iki dosya. Bip testleri zayıflamadı (3 mutasyon yakalandı); kendi-adres süzgeci mutasyonu artık yakalanıyor. İncelemecinin bildirdiği (Linux bulut VM): `fmt` 0; `clippy -D warnings` 0; `cargo test --workspace --locked` 1025 geçti / 0 kaldı / 9 yok sayıldı; release derleme 0.

**CI 49482434839 (`4b03fb7`): üç iş de yeşil.** Windows: `clippy` geçti; 1043 geçti / 0 kaldı / 12 yok sayıldı; çağrı adımları varsayılan/hafif/güçlü/uyarlamalı 2/2 CLEAN. macOS arm64: `clippy` geçti; 1090 geçti / 0 kaldı / 14 yok sayıldı; çağrı adımları varsayılan/hafif/güçlü 2/2 CLEAN; yineleme döngüleri 20/20. Supply-chain yeşil.

ÇALIŞTIRILMADI: gerçek Windows/M1 cihazı (bipin duyulması, simge durumunda/tepside yinelenmesi), iki evde adres kodu (T016-GC), cargo-fuzz (incelemeci ortamında; yazar 66 sn koşmuştu), `cargo deny`/`audit` bu turda ayrıca (Cargo değişmedi; CI geçti). `app.rs`/`ui.rs` yalnız CI'da derlendi.

**Karar: T016-C ACCEPTED (kısmi)** — elle testler T016-GC'de. Ertelenenler: T016C-D2 (elle test), `fuzz/Cargo.lock` yenilemesi ve `fuzz/README.md` satırı (T019 turuna eklendi), iki yapıştırma düğmesinin teke inmesi (T017).

## T019 — İngilizce arayüz (adım 1: metin tablosu)

### Uygulama (2026-12-15) — `c1ead57` (birleştirme `6107885`)

Tüm kullanıcı metinleri `sv-app/src/vm/i18n.rs` tablosunda (308 uygulama metni + motorun 55 sabit metni ve 12 ağ hatası metni için İngilizce satır); `UiSettings.language` = `Auto`/`Tr`/`En` (eski dosya ve bilinmeyen değer → `Auto`); Ayarlar → Pencere'de "Dil / Language"; dil değişimi anında geçerli. Görünüm değişmedi (amaç). Yazarın bildirdiği (yalnız Linux bulut VM): `fmt` 0; `check` 0; `clippy -D warnings` 0 (ayrıca Windows hedefi için `sv-app` ve `sv-platform`, macOS hedefi için yalnız `sv-platform`); `cargo test --workspace --locked` 1042 geçti / 0 kaldı / 9 yok sayıldı; release derleme 0; `cargo deny --offline check` temiz; 5 elle mutasyon yakalandı; Türkçe metinler betikle karşılaştırıldı (281/281, iki şablonda yalnız yer tutucu adı değişti). ÇALIŞTIRILMADI: macOS `sv-app` derlemesi/`clippy`'si, gerçek Windows/macOS'ta hiçbir şey (arayüz, dil seçimi, işletim sistemi dil sorgusu), `cargo audit`, İngilizce metinlerin ana dili İngilizce olan biri tarafından okunması.

Entegratör kararları:
- `Auto` Windows'ta **görüntü dilini** izler (`GetUserDefaultUILanguage`); ilk talimattaki bölge ayarı (`GetUserDefaultLocaleName`) hatalıydı, birleştirmeden önce düzeltildi.
- Tepsi menüsü etiketleri uygulamanın tablosundan gelir ama yalnız **açılıştaki dille** (canlı değişim `message_window.rs` değişikliği ister — ertelendi). Bunun için `sv-platform/src/tray.rs` ve `sv-app/src/platform.rs` yetkilendirildi.
- Cargo: yalnız özellik bayrakları (`Win32_Globalization`; `objc2-foundation` `NSArray`, `NSLocale`); `Cargo.lock` değişmedi. `fuzz/Cargo.lock` yenilendi (T015-B'den beri eskiydi).
- Kabul edilen sapmalar: dil seçici "Pencere" bölümünde; bilinmeyen dil değeri mevcut "düzeltildi" notunu gösterir (metni tam oturmuyor); "Kardeşimi ara" yönlendirme metni T017'ye bırakıldı.
- T008B-O6/D10/D12/D13 bu turda kapatıldı (yazarın bildirimi; inceleme doğrulayacak); ADR-005 Ek D'deki sayı entegratörce düzeltildi.

### İnceleme 1 (2026-12-15, yazardan ayrı `sv-reviewer`): FIX_REQUIRED

İncelemecinin bildirdiği (Linux bulut VM): `fmt` 0; `check` 0; `clippy -D warnings` 0; `cargo test --workspace --locked` iki kez 1042 geçti / 0 kaldı / 9 yok sayıldı; release derleme 0; `cargo deny --offline check` ve `cargo audit --no-fetch` temiz (çevrimdışı). 8 mutasyon: 7 yakalandı, 1 hayatta (D1). Türkçe metinler bağımsız betikle doğrulandı: 281 metnin 279'u bayt bayt aynı, 2'sinde yalnız yer tutucu adı değişti (çıktı aynı); denetimler, sıraları ve etkinlik koşulları değişmedi; "Kabul et" hâlâ yalnız fare tıklaması + 600 ms; ses yoluna dokunulmadı. İngilizce tablonun tamamı okundu: güvenlik anlamı kaybı yok.

**CI 49499148884 (`6107885`): Windows KIRMIZI, macOS yeşil, supply-chain yeşil.** Windows: `fmt`/`check`/`clippy` geçti; testler 1056 geçti / **3 kaldı** / 12 yok sayıldı; çağrı adımları ve paketleme **atlandı** (bu baş için doğrulanmadı). macOS: `clippy` ve release geçti (macOS `sv-app` ilk kez derlendi); 1106 geçti / 0 kaldı / 14 yok sayıldı; çağrı adımları varsayılan 2/3 CLEAN (bir koşu DIRTY, deadline_miss=0), hafif 2/2, güçlü 2/2.

| No | Önem | Bulgu | Karar |
|---|---|---|---|
| T019-Y1 | YÜKSEK | Kaynak dosyayı okuyan üç test `\n` satır sonu varsayıyor; Windows koşucusu CRLF ile çekiyor → 3 test kalıyor (`i18n` ×2, `text_all_is_complete`). | Düzeltme turu 1 (testlerde satır sonu normalleştirme; `.gitattributes` eklenmeyecek). |
| T019-O1 | ORTA | İngilizce `README.txt` dosyaları pakete girmiyor ama içlerinde "pakette" yazıyor. | Düzeltme turu 1; `packaging/build-dist.ps1`, `packaging/macos/build-app.sh` ve iki `BENIOKU.txt` yetkilendirildi. |
| T019-D1 | DÜŞÜK | "Türkçe sabit kalmadı" taraması yalnız Türkçe'ye özgü harfleri yakalıyor ("Kapat" kaçıyor). | Düzeltme turu 1 (izin listeli tarama). |
| T019-D2 | DÜŞÜK | Ağ hatası metinleri testi türleri elle sayıyor. | Düzeltme turu 1 (tüketici `match`). |
| T019-D3 | DÜŞÜK | İngilizce ifade düzeltmeleri; ayrıca STUN onay metni (TR+EN) hazır beklemedeki sorguları anmıyor — onay metni olduğundan eksik söylüyor (T016-B'den beri). | Düzeltme turu 1; Türkçe onay metni de düzeltilecek (platforma göre). |
| T019-D4 | DÜŞÜK | `USE_ADDRESS_CODE` TR "yapıştır" / EN "Use"; "Kardeşimi ara" yönlendirmesi eski. | T017. |

### Düzeltme turu 1 (2026-12-15) — `7623270` (birleştirme `a8a9c86`)

T019-Y1: üç kaynak tarama testi satır sonlarını normalleştiriyor; CRLF kanıt testleri eklendi (yazar taranan dosyaları gerçekten CRLF'e çevirip testleri koşturdu: geçti). T019-O1: iki paketleme betiği `README.txt`'yi kopyalıyor, iki `BENIOKU.txt` listeliyor (betikler yerelde ÇALIŞTIRILMADI). T019-D1: `ui.rs`/`app.rs` içinde harf içeren her dize sabiti, 24 girdili açık izin listesi dışında testi düşürüyor. T019-D2: `AuthResultCode` tüketici `match` ile; `NetError` `#[non_exhaustive]` olduğundan kapsamı sv-net kaynağı okunarak denetleniyor (sapma, kabul edildi). T019-D3: STUN onay metni (TR+EN) hazır beklemedeki sorguları anıyor; macOS çeşitlemesi ağ değişimi cümlesini içermiyor; İngilizce ifade düzeltmeleri. Yazarın bildirdiği (Linux): `fmt` 0; `clippy -D warnings` 0 (Linux, Windows hedefi `sv-app`+`sv-platform`, macOS hedefi `sv-platform`); `cargo test --workspace --locked` 1046 geçti / 0 kaldı / 9 yok sayıldı; release derleme 0. ÇALIŞTIRILMADI: paketleme betikleri, gerçek Windows CRLF çekimi (CI gösterecek), macOS `sv-app` `clippy`'si, gerçek cihaz.

### İnceleme 2 (2026-12-15, yazardan ayrı `sv-reviewer`): ACCEPT

Kritik/yüksek/orta açık bulgu yok. Fark iddia edilen 9 dosya; `ui.rs`'te tek kod satırı, `session.rs`'te yalnız test. Türkçe metinler onay metni dışında bayt bayt aynı. İncelemecinin bildirdiği (Linux bulut VM): `fmt` 0; `clippy -D warnings` 0; `cargo test --workspace --locked` 1046 geçti / 0 kaldı / 9 yok sayıldı; release derleme 0; taranan kaynaklar CRLF'e çevrilerek ilgili testler koşuldu: geçti; `ui.label("Kapat")` mutasyonu artık yakalanıyor.

**CI 49508486386 (`a8a9c86`): üç iş de yeşil.** Windows: 1063 geçti / 0 kaldı / 12 yok sayıldı; çağrı adımları varsayılan/hafif/güçlü/uyarlamalı 2/2 CLEAN; paketleme koştu, pakette `README.txt` var ve SHA256SUMS'taki özeti depodaki dosyayla aynı. macOS arm64: 1110 geçti / 0 kaldı / 14 yok sayıldı; çağrı adımları varsayılan 2/2, hafif 3 denemede 2 CLEAN (bir koşu DIRTY, deadline_miss=0, render_underruns 2/1), güçlü 3 denemede 2 CLEAN (bir koşu deadline_miss=1) — 2/3 kapısı içinde, bu turda ses yolu kodu değişmedi (T008B-D9 ile aynı koşucu zamanlama sorusu; gerçek M1 ölçümü bekliyor); pakette `README.txt` var, özeti eşleşiyor. Supply-chain yeşil.

ÇALIŞTIRILMADI: gerçek Windows/macOS'ta arayüz, dil seçimi, paketler; İngilizce/Türkçe yeni cümlelerin ana dili konuşan biri tarafından okunması; `cargo deny`/`audit` yerelde (CI geçti).

**Karar: T019 adım 1 ACCEPTED (kısmi)** — elle deneme kullanıcıda. Ertelenenler (T017 turuna eklendi):

| No | Önem | Bulgu | Karar |
|---|---|---|---|
| T019-D5 | DÜŞÜK | STUN onay metni (TR+EN, iki platform) "adres kodu oluştururken" de sorgu yapıldığını anmıyor (T016-C'den beri). | T017 turunda düzeltilecek. |
| T019-D6 | DÜŞÜK | Harf taraması yalnız `ui.rs`/`app.rs`'i kapsıyor; `vm/*` içindeki ASCII Türkçe kelime yakalanmaz. | T017 turunda. |
| T019-D7 | DÜŞÜK | İki kaynak satırı 100 karakteri aşıyor (dize sabiti). | T017 turunda. |
| T019-D4 | DÜŞÜK | (önceki) `USE_ADDRESS_CODE` TR/EN farkı; "Kardeşimi ara" yönlendirmesi. | T017. |
| — | not | Tepsi menüsü dili yalnız açılışta alır; canlı değişim `message_window.rs` ister. | Sonraya. |

## T017 — arayüzü sadeleştirme

### Uygulama (2026-12-19) — `2854e8a` (birleştirme `908c529`)

İki sekme (Görüşme / Ayarlar); ana ekran duruma göre tek iş (eşleşme sihirbazı, boşta büyük "Ara", bağlanıyor, gelen arama, görüşme); Güven/İstatistik/Tanılama Ayarlar → Gelişmiş altında kapalı; ayarlar gruplandı (Ses, Kısayollar, Genel, Bağlantı, Gelişmiş); bağlantı kalitesi tek kelime (İyi/Orta/Zayıf — eşikler plan değeri, DOĞRULANMADI); yeni `vm/{wizard, quality, look}.rs`. T019-D4…D7 bu turda kapatıldı (yazarın bildirimi). Motor/ağ/ses kasaları, Cargo, CI, paketleme değişmedi. Yazar bir kez kullanım sınırı yüzünden yarıda kesilip kaldığı yerden sürdürüldü.

Yazarın bildirdiği (yalnız Linux bulut VM): `fmt` 0; `check` 0; `clippy -D warnings` 0 (Linux; Windows hedefi `sv-app`+`sv-platform`; macOS hedefi yalnız `sv-platform`); `cargo test --workspace --locked` iki kez 1064 geçti / 0 kaldı / 9 yok sayıldı; release derleme 0; `cargo deny --offline check` ve `cargo audit --no-fetch` temiz (çevrimdışı); 14 elle mutasyon yakalandı. ÇALIŞTIRILMADI: arayüz hiç çizilmedi (gerçek cihaz yok); ekran görüntüleri yapılmadı (`egui_kittest` çevrimdışı önbellekte yok — ağ gerekir); macOS `sv-app` `clippy`'si.

Entegratör notları: ekran görüntüsü üretimi ertelendi (ağ izni ister; ayrı karar). Motorun kendi uyarı metinleri ana ekranda hâlâ "IP/adres" diyebilir (motor kapsam dışıydı). Yeni sihirbaz metinleri "sen", eski metinler "siz" diyor — incelemeden sonra karar.

### İnceleme 1 (2026-12-19, yazardan ayrı `sv-reviewer`): ACCEPT

Kritik/yüksek açık bulgu yok; 1 orta + 9 düşük. Fark iddia edilen on dosya; `sv-app` dışında değişiklik yok. İncelemecinin bildirdiği (Linux bulut VM): `fmt` 0; `check` 0; `clippy -D warnings` 0; `cargo test --workspace --locked` iki kez 1064 geçti / 0 kaldı / 9 yok sayıldı; release derleme 0; `cargo deny --offline check` ve `cargo audit --no-fetch` temiz (çevrimdışı). 20 mutasyon: 19 yakalandı, 1 hayatta (D7). Eski her denetimin yeni yeri temel `ui.rs` ile tek tek karşılaştırıldı: işlev kaybı yok, etkinlik kuralları ve onay pencereleri aynı. Güvenlik adımları korunmuş (kod uyarıları, sesli dört kelime, parola kutuları, pano yalnız düğmeyle, "Kabul et" yalnız fare + 600 ms, STUN yalnız "Evet"/kutu ile).

**CI 50472042784 (`908c529`): üç iş de yeşil.** Windows: `clippy` geçti; 1081 geçti / 0 kaldı / 12 yok sayıldı; çağrı adımları varsayılan/hafif/güçlü/uyarlamalı 2/2 CLEAN; paketleme koştu. macOS arm64: `clippy` geçti (macOS `sv-app` dahil); 1128 geçti / 0 kaldı / 14 yok sayıldı; çağrı adımları varsayılan/hafif/güçlü 2/2 CLEAN; paketleme koştu. Supply-chain yeşil.

ÇALIŞTIRILMADI: arayüz hiçbir gerçek ekranda çizilmedi/görülmedi (ekran görüntüsü yok); `app.rs`/`ui.rs` bağlantı kodunun mutasyonu (Linux'ta derlenmez); yeni metinlerin ana dili konuşan biri tarafından okunması. Yazarın tam metin listesi incelemeciye verilmedi (kabul kriteri "doğrulanamadı"; metinler betikle karşılaştırıldı).

**Karar: T017 ACCEPTED (kısmi)** — gerçek cihazda görme/deneme kullanıcıda (T017-GC). Aşağıdakiler aynı gün başlatılan ek turda ("sen" hitabı + bulgular) düzeltiliyor:

| No | Önem | Bulgu | Karar |
|---|---|---|---|
| T017-O1 | ORTA | Ayarlar → Bağlantı'daki STUN onay metni "bu sunucuya" diyor ama sunucu artık orada görünmüyor (Gelişmiş'e taşındı). | Ek tur: metne sunucu adı doldurulacak. |
| T017-D1 | DÜŞÜK | Sihirbazda "Evet" + geçersiz sunucu: sessizce STUN kapalı devam ediyor. | Ek tur. |
| T017-D2 | DÜŞÜK | Motorun adres hataları ana ekranda "IP" diyor ve alanın Gelişmiş'te olduğunu söylemiyor; teknik kelime testi `banners`/`firewall_note`'u kapsamıyor. | Ek tur. |
| T017-D3 | DÜŞÜK | Dört kelime ekranında "Aynı" vurgulu yeşil düğme — güvenlik kararında yönlendirme. | Ek tur: iki düğme eşit. |
| T017-D4 | DÜŞÜK | "sen"/"siz" karışık. | Kullanıcı kararı 2026-12-19: hepsi "sen" — ek tur. |
| T017-D5 | DÜŞÜK | "oda açarken"/"Odayı kapat" eski; `OWN_CODE_LAN_ONLY` anahtarın yerini söylemiyor. | Ek tur. |
| T017-D6 | DÜŞÜK | macOS `BENIOKU`/`README` eski düğme adlarını ve "gri" görünümü anlatıyor; kök README'ler beş sayfa diyordu. | Paket dosyaları ek turda; kök README'ler entegratörce düzeltildi. |
| T017-D7 | DÜŞÜK | `screen()` `Place`/`Consent` aşamalarında testsiz (hayatta kalan mutasyon). | Ek tur. |
| T017-D8 | DÜŞÜK | Karşı tarafın mikrofon durumu 3/3 adımında görünmüyor; bas-konuş satırı yalnız iki ekranda. | Mikrofon durumu ek turda; gerisi elle testte izlenecek. |
| T017-D9 | DÜŞÜK | Yeniden bağlanırken son kalite kelimesi görünmeye devam ediyor. | Ek tur. |

### Ek tur (2026-12-19) — `c0b1534` (birleştirme `eaf6800`)

Kullanıcı kararı "hepsi sen": uygulama tablosundaki, motorun kullanıcıya gösterilen metinlerindeki (`session.rs` `text` sabitleri, `controller.rs` `describe_net_error`) ve iki `BENIOKU.txt`'deki bütün Türkçe hitap "sen" oldu; iki kardeşe birden seslenen çoğullar ve işletim sistemi pencerelerinden alıntılar olduğu gibi kaldı; yeni test kalan "siz" biçimlerini yakalıyor (izin listeli). T017-O1, D1, D2, D3, D5, D6, D7, D8 (mikrofon durumu), D9 düzeltildi (yazarın bildirimi). "Oda" sözü kullanıcı metinlerinden çıkarıldı ("davet" kullanılıyor); bu nedenle bazı İngilizce satırlar da değişti. Motorda yalnız metin değişti (yazarın bildirimi; inceleme doğrulayacak).

Yazarın bildirdiği (yalnız Linux bulut VM): `fmt` 0; `clippy -D warnings` 0 (Linux; Windows hedefi `sv-app`+`sv-platform`; macOS hedefi `sv-platform`); `cargo test --workspace --locked`: ilk iki koşu **kaldı** (684 geçti / 1 kaldı — `session_quic.rs` eski metni karşılaştırıyordu), düzeltmeden sonra iki koşu 1069 geçti / 0 kaldı / 9 yok sayıldı; release derleme 0. ÇALIŞTIRILMADI: `cargo deny`/`audit` (bağımlılık değişmedi), macOS `sv-app` `clippy`'si, gerçek cihaz, ekran görüntüsü.

### Ek tur incelemesi (2026-12-19, yazardan ayrı `sv-reviewer`): ACCEPT

Kritik/yüksek/orta açık bulgu yok; 4 düşük. Motorda yalnız metin değişti (dize ve yorumlar çıkarılarak belirteç karşılaştırması: `session.rs` aynı; `controller.rs`'te yalnız biçim). Değişen 104 Türkçe metnin hepsi okundu: anlam ve güvenlik içeriği korunmuş. İncelemecinin bildirdiği (Linux bulut VM): `fmt` 0; `clippy -D warnings` 0; `cargo test --workspace --locked` iki kez 1069 geçti / 0 kaldı / 9 yok sayıldı; release derleme 0; `cargo deny --offline check` ve `cargo audit --no-fetch` temiz (çevrimdışı). 14 mutasyon: 9 yakalandı, 5 hayatta (D11–D13).

**CI 50479186223 (`eaf6800`): üç iş de yeşil.** Windows: 1086 geçti / 0 kaldı / 12 yok sayıldı; dört çağrı adımı 2/2 CLEAN; paket kuruldu. macOS arm64: 1133 geçti / 0 kaldı / 14 yok sayıldı; üç çağrı adımı 2/2 CLEAN; paket kuruldu, `BENİOKU.txt` ve `README.txt` özetleri kaynakla aynı. Supply-chain yeşil.

ÇALIŞTIRILMADI: arayüzün gerçek Windows/Mac ekranında görülmesi; yerelde çapraz hedef `clippy` (CI kapsıyor); güncel danışma veritabanıyla `cargo audit`.

**Karar: T017 ek turu ACCEPTED (kısmi).** Ertelenenler (T018 turuna eklendi):

| No | Önem | Bulgu | Karar |
|---|---|---|---|
| T017-D10 | DÜŞÜK | `packaging/macos/BENIOKU.txt:40` "Aşağı kaydırın" — kalan tek "siz" biçimi. | T018 turunda. |
| T017-D11 | DÜŞÜK | "sen" denetleyicisi boşluklu: emir kipleri sabit 33 kelimelik liste (olumsuz "-mayın/-meyin" yok), izinli kelimeler her metinde geçerli, öz-sınamada kalın ünlülü örnek yok, `BENIOKU` dosyaları taranmıyor. Koddaki metinlerde kalan "siz" yok (incelemecinin taraması). | T018 turunda. |
| T017-D12 | DÜŞÜK | `address_input_text` testinde `Unusable` eşlemesi sabitlenmemiş; bir belge yorumu yanlış testin üstünde kaldı. | T018 turunda. |
| T017-D13 | DÜŞÜK | "Yalnız Gelişmiş'te" kaynak denetimi dört motor metninden yalnız birini arıyor; arayüz etiketlerini anan motor metinleri ile etiketler arasında bağ testi yok. | T018 turunda. |

## T018 — macOS bas-konuş (yalnız dinleyen `CGEventTap`)

### Uygulama (2026-12-19) — `0267816` (birleştirme `679bc9f`)
Yazar raporu: Linux'ta fmt/check/clippy temiz, 1082 test geçti (2 koşu), Windows ve macOS hedeflerine çapraz clippy temiz, deny/audit çevrimdışı tamam. **macOS'ta hiçbir şey ÇALIŞTIRILMADI**; tuş kodları, izin akışı ve olay teslimi DOĞRULANMADI. `Cargo.lock`: yeni paket yok, yalnız `sv-platform` üzerinde iki kenar. T017-D10…D13 bu turda kapatıldı.

### İnceleme 1 (2026-12-19, yazardan ayrı `sv-reviewer`): ACCEPT
Kritik/yüksek bulgu yok. Denetçi koşuları: Linux 1082 geçti ×2, fmt/check/clippy/release temiz, Windows ve macOS (`sv-platform`) çapraz clippy temiz, deny/audit çevrimdışı tamam. 32 mutanttan 29'u yakalandı (sağ kalan 3: T018-D2 ve D3). CI 50513963181 (`679bc9f`): supply-chain yeşil; Windows 1099/0, dört çağrı adımı 2/2 CLEAN, paket üretildi; macOS 1091/0 — **Mac `sv-app` kodu ilk kez gerçekten derlendi, clippy temiz** — çağrı adımları: varsayılan 3 denemede 2 CLEAN (bir denemede deadline_miss=1; koşucu zamanlaması, T008B-D9 ile aynı soru), hafif ve güçlü 2/2 CLEAN, `.app` üretildi. Windows gerilemesi: taşınan `hub` kodu tabanla satır satır aynı, `rebind()` Windows'ta aynı davranış (okuyarak + Windows CI; `platform.rs` için birim testi yok).

| # | Önem | Bulgu | Karar |
|---|---|---|---|
| T018-O1 | ORTA | `mac_tap.rs:893` `run_in_mode` sonucu atılıyor: çalışma döngüsünde kaynak kalmazsa (ör. izin çalışırken geri alınırsa — DOĞRULANMADI) iş parçacığı tam işlemciyle döner, arayüz "izin var" demeye devam eder. PTT yine kapalıya düşer ama oyun FPS'ini etkiler | Ek turda düzeltilecek |
| T018-D1 | DÜŞÜK | Yan biti göndermeyen klavyede genel Shift/Ctrl/Option ataması, iki yan sırayla bırakılınca basılı kalıyor (PTT ~0,5–0,75 sn sonra bekçiyle bırakılır; sustur/sağırlaştır bir basışı kaçırır); yorum yanlış | Ek tur |
| T018-D2 | DÜŞÜK | `Debug` gizlilik testi tuş kodu sızıntısını yakalamıyor (2 mutant sağ kaldı) | Ek tur |
| T018-D3 | DÜŞÜK | "Gereğinden fazlasını okumaz" sırası yalnız tuş basışında test ediliyor (2 mutant sağ kaldı) | Ek tur |
| T018-D4 | DÜŞÜK | `unsafe` düzeni: `with_state` güvenli fn olarak ham işaretçi açıyor; bir SAFETY yorumu yanlış gerekçe veriyor (kod sağlam); geri çağrıda `catch_unwind` yok | Ek tur |
| T018-D5 | DÜŞÜK | Kayıtlı PTT tuşu Mac'te kullanılamıyorsa uyarı yanıltıcı ("yeniden başlat" / "izin gerekli") | Ek tur |
| T018-D6 | DÜŞÜK | "Yalnız atadığın tuşlara bakar" ifadesi abartılı: her tuş olayı atanmış mı diye karşılaştırılıp atılıyor (okunmuyor, saklanmıyor) | Ek tur — metin düzeltilecek |
| T018-D7 | DÜŞÜK | `platform.rs:331` bırakma sırası yorumu yanlış (zararsız) | Ek tur |
| T018-D8 | DÜŞÜK (kapsam dışı bulundu) | `packaging/macos/build-app.sh` mikrofon izni metni "sesinizi" (siz) diyor; "sen" taraması bu betiği kapsamıyor | Ek tur (entegratör onayı: yalnız bu metin + tarama) |
| T018-D9 | DÜŞÜK | Ünsüzle biten çoğul emirler ("indirin", "kurun") hâlâ sabit listeyle yakalanıyor | Ertelendi — mevcut metinlerde örnek yok; yeni metin eklenince liste büyütülür |

ÇALIŞTIRILMADI: gerçek macOS'ta hiçbir şey (izin, dinleme, tuş kodları, parola alanı, tam ekran oyun, App Nap); `platform.rs`/`hub` mutantları (Linux'ta derlenmiyor, testi yok). Elle test listesine dört madde eklendi (T018-GC).

### Ek tur (2026-12-19) — `cee555d` (T018-O1, D1…D8) ve T020 adım 1–3 (`e6995c1`, `f65b265`, `f576e95`)
Yazar raporları: Linux 1088 test geçti; Windows ve macOS çapraz clippy temiz; macOS'ta hiçbir şey ÇALIŞTIRILMADI. T020: ekran görüntüsü iş akışı, Windows'ta `SEFAVOICE_RENDERER=wgpu` (varsayılan `glow` değişmedi), kısa sayfalarda pencerenin kalanının boyanmaması düzeltmesi (`ui.rs`, `CentralPanel`). Entegratör onayları: `VM_NEUTRAL_LITERALS` içine `"wgpu"`, Windows `run()` içine çizici log satırı, adım 2'de `capture.ps1` (base64 günlük çıktısı — entegratör ortamı Actions çıktılarını indiremiyor), `build-app.sh` içinde yerel ağ izin metni ("kardeşinin").

### Ek tur incelemesi (2026-12-19, yazardan ayrı `sv-reviewer`): A (T018 ek tur) ACCEPT · B (T020) ACCEPT
Denetçi koşuları: Linux 1088 geçti ×2, fmt/check/clippy/release temiz, Windows ve macOS (`sv-platform`) çapraz clippy temiz, deny/audit çevrimdışı tamam; 22 mutanttan 21'i yakalandı. O1 ve D1…D8 kapandı (O1 ve D1 kalıntılarıyla, aşağıda). CI: 50525818706 (`f65b265`) **Windows kırmızı** — `sv-engine` `pipeline_quic::quic_loopback_both_directions_with_impairment` ve `pipeline_threads::controller_drives_pipeline` (koşucuda RX süre aşımı; bu aralıkta motor/ağ/çekirdek/ses kasalarında değişiklik yok) — denetçi kararı: koşucu zamanlaması, gerileme değil. 50530293108 (`0f8ee04`, aynı kod + README/PNG) **yeşil**: Windows 1105/0, dört çağrı adımı 2/2 CLEAN; macOS yeşil, çağrı adımları 2/2 CLEAN (bilgi amaçlı döngüde `adaptation_reacts…` 19/20).

| # | Önem | Bulgu | Karar |
|---|---|---|---|
| T018-O2 | ORTA | Geri çağrı, dinleyici devre dışı kalınca kendisi yeniden etkinleştiriyor ve bu `SliceGuard` sayacına girmiyor: macOS her seferinde hemen yeniden devre dışı bırakırsa (DOĞRULANMADI) sınırsız döngü → tam işlemci. Gizlilik etkilenmez, PTT bırakılır | Ertelendi — davranış ancak gerçek Mac'te görülebilir (T018-GC "izni geri alma" maddesi); Mac denemesinden sonraki turda düzeltilecek. O zamana kadar kullanıcıya deneme sırasında izni geri almaması söylendi |
| T018-D10 | DÜŞÜK | Yan biti olmayan klavyede **tek yana** atanmış değiştirici tuş, öteki yan da basılıysa basılı kalıyor (bekçi ~0,5–0,75 sn sonra bırakır) | Ertelendi — olağan dışı klavye; aynı turda |
| T018-D11 | DÜŞÜK | Dinleyici çalışırken izin yeniden denetlenmiyor; izin sessizce geri alınırsa arayüz "izin var" demeye devam edebilir (DOĞRULANMADI) | Ertelendi — aynı turda |
| T018-D12 | DÜŞÜK | `SliceGuard` süreyi değil dilim sayısını sayıyor; birkaç ms içinde üç "devre dışı" dilim erken vazgeçirebilir | Ertelendi — aynı turda |
| T018-D13 | DÜŞÜK | `Debug` sabitlemesi `KeyboardRelease`'in tek biçimini kapsıyor (1 mutant sağ kaldı; gerçek sızıntı yakalanıyor) | Ertelendi |
| T020-D1 | DÜŞÜK (süreç) | Adım 2'de `capture.ps1` yetkili dosyalarda yazmıyordu | Kapandı — entegratör onayı yukarıda kayıtlı |
| T020-D2 | DÜŞÜK (bilgi) | Depo açık olduğu için görüntüler ve günlükler entegratör bakmadan herkese açık iş günlüğüne düşüyor. Atılacak profil, kapalı hazır bekleme, yalnız iki sihirbaz düğmesi + sekme tıklaması; "zaten eşleştik" bağlantısına ~20 px pay var | Kabul edildi — kalan risk küçük; betik değişirse yeniden bakılır |
| CI-1 | DÜŞÜK (not) | İki `sv-engine` zamanlama testi Windows koşucusunda bir kez kırıldı, aynı kodla sonraki koşuda geçti | İzlenecek; tekrarlarsa eşikler ayrı görevde ele alınır |

ÇALIŞTIRILMADI: gerçek macOS'ta hiçbir şey; `platform.rs` `drop_lost_tap` mutantları (yalnız macOS'ta derlenir); `glow` ile ve macOS'ta arka plan düzeltmesinin görüntüsü (yalnız Windows + wgpu görüntüsü var).


## T021 — Arayüzü baştan tasarlama (Apple tarzı, açık + koyu)

**Uygulama:** `d9fd283` (birleştirme `968b32e`, taban `97d6cde`). Yalnız yetkili dosyalar; `app.rs`, Cargo ve bağımlılık değişmedi.

**Gerçek ekran görüntüleri (CI Windows, açık tema, koşu 50570189595):** entegratör 12 görüntüye baktı; ana sayfa, sihirbaz "yer" adımı ve Ayarlar onaylanan tasarıma uyuyor, Segoe UI yüklendi. Görülmeyenler: koyu tema, hazır/gelen arama/görüşme içi/bağlanıyor/SAS ekranları, macOS.

**Denetim 1 (bağımsız denetçi): FIX_REQUIRED.** Davranış karşılaştırması: `app.*`/`wizard.*` çağrıları aynı, kapılar korunmuş; gelen arama korumaları zayıflamamış (Reddet solda, Kabul sağda). Kodlar hâlâ gizli alan; günlükte yol yok. Linux: fmt, clippy, Windows çapraz clippy temiz; test 1097/0 ×2. 21 mutanttan 15'i yakalandı.

| No | Önem | Bulgu | Karar |
|---|---|---|---|
| T021-Y1 | YÜKSEK | `egui::Spinner` her karede yeniden çizim istiyor (bağlanıyor/bekleme ekranları); görev dosyasına ve `vm/repaint.rs` kuralına aykırı | Düzeltilecek (ek tur) |
| T021-O1 | ORTA | Alt yazı "Sunucu yok": dış adres seçeneği açıkken doğru değil | Düzeltilecek: "Ses sunucusu yok · …" |
| T021-D1 | DÜŞÜK | Bas-konuş kapalı satırı sağırlaştırılmışken / susturma doğrulanmamışken de "mikrofonun açık" diyor | Düzeltilecek |
| T021-D2 | DÜŞÜK | Uyarılar kaydırma alanının içine alınmış; aşağı kaydırılmışken yeni uyarı görünmeyebilir | Düzeltilecek |
| T021-D3 | DÜŞÜK (DOĞRULANMADI, tahmin) | Küçük pencerede gelen arama düğmeleri için kaydırma gerekebilir | Basitse düzeltilecek |
| T021-D4 | DÜŞÜK | Yazı tipi: ön denetim epaint'in denetlediğinden fazlasını denetliyor; kalan çökme riski düşük. SFNS ağırlık ekseni DOĞRULANMADI | Kabul; Mac denemesinde bakılır |
| T021-D5 | DÜŞÜK | Çizim kodu Linux'ta derlenmediği için testler ona bağlı değil (6 mutant yaşadı: küçük düğme hedefi, yıkama önbelleği, yol günlüğü, Kabul koruması, `ChooseYTo`, `ChooseX`) | Kaynak tarama testleri eklenecek |
| T021-D6 | DÜŞÜK | Görsel farklar: açılır kutular, katlanır satır oku, çift başlık düzeyi, tuş satırları hizası | Ek turda; mikrofon testinin yeri ve eski metinlerdeki "kutu" sözü ertelendi |

**CI 50570189551 (`968b32e`): yeşil sayılmaz.** Windows'ta yalnız `sv-engine` `pipeline_quic::quic_loopback_both_directions_with_impairment` kırıldı (T021 `sv-engine`'e dokunmuyor; CI-1 ile aynı test, ikinci kez görüldü); Windows `sv-app` 161/0. macOS işi denetim bittiğinde sürüyordu.

ÇALIŞTIRILMADI: gerçek Windows/Mac cihazda hiçbir şey; koyu tema görüntüsü; yerelde release, deny, audit.

### T021 ek tur ve denetim 2

**Düzeltme turu:** `7b86c05` (birleştirme `1805fed`). Y1, O1, D1, D2, D3, D5 düzeltildi; D6'dan tuş satırları, katlanır satır oku ve çift başlık düzeltildi. Ek: `capture.ps1` koyu geçişi (yalnız CI'da, tek HKCU değeri, `finally` ile geri alınır).

**Gerçek ekran görüntüleri (koşu 50574634012):** 16 görüntü, entegratör baktı. Koyu görünüm ilk kez görüldü, okunaklı. Hâlâ görülmeyenler: hazır/gelen arama/görüşme içi/bağlanıyor/SAS ekranları (iki temada), macOS, küçük pencere düzeni.

**Denetim 2 (aynı bağımsız denetçi): ACCEPT.** Delta davranış değiştirmiyor (tuş satırları, katlanır satırlar aynı kalıcı kimlikler, sabit uyarılar, gelen arama korumaları). Linux fmt/clippy/Windows çapraz clippy temiz, test 1099/0 ×2. 15 mutanttan 10'u yakalandı; denetim 1'den kalanların M21 dışında hepsi artık yakalanıyor.

| No | Önem | Bulgu | Karar |
|---|---|---|---|
| T021-D7 | DÜŞÜK | Test boşlukları: devre dışı tuş düğmesi koruması yalnız `ui_kit` içinde (M24), katlanır satırların kapalı başlaması (M25), kaplama sırasında uyarıların gizlenmesi (M26), bas-konuş kapalı satırı koşulu (M27) kaynak taramasıyla korunmuyor | Ertelendi — davranış doğru; bir sonraki arayüz turunda `ui_drawing_guards` genişletilir ve çağrı yerine `&& free` eklenir |
| T021-D8 | DÜŞÜK | Bölüm etiketinde sözcük yinelemesi: "Ses · Ses cihazları" | Ertelendi — kullanıcı dönüşleriyle birlikte |
| T021-D9 | DÜŞÜK | Açılır kutular hâlâ egui'nin gri kutusu (yalnız ok değişti) | Ertelendi — görmeden değiştirmek açılan listeyi bozabilir; gerçek cihaz dönüşünden sonra |
| T021-D4 | DÜŞÜK | Yazı tipi kalan riski; SFNS ağırlık ekseni DOĞRULANMADI | Mac denemesinde bakılır |
| T021-D10 | DÜŞÜK | Yıkama önbelleği testsiz (M21; yalnız başarım) | Kabul |

**CI 50574634014 (`1805fed`): tam yeşil değil.** supply-chain ve Windows yeşil (1116/0, arama adımları 2/2 CLEAN). macOS: testler 1163/0, ama `call --ns strong --expect-clean` adımı 3 denemede 1 CLEAN ile kırıldı — T021'in dokunmadığı ses adımı, T008B-CI ile aynı. CI-1 notu: `pipeline_quic::quic_loopback_both_directions_with_impairment` bilinen 4 Windows koşusunun 2'sinde kırıldı (50525818706, 50570189551).

ÇALIŞTIRILMADI: elle test T021-GC (Windows ve Mac); yerelde release/deny/audit; macOS arayüzü.

**CI 50578288617 (`f421bc1`, aynı kod + belgeler/görüntüler): yeşil** — supply-chain, Windows ve macOS işleri başarılı. `main` bu commit'e ileri sarıldı (2026-12-20, kullanıcı isteği).


## T022 — İlk eşleşmede mikrofon kapalı ("basılı tut, konuş")

**Uygulama:** `a3c8a70` (birleştirme `a32dd00`, taban `4ad8ba3`); CI düzeltmesi `b83fec9` (yalnız `.github/workflows/ci.yml`: macOS `lo0` takma adlarına 127.0.0.68 ve .69 eklendi; entegratör onayı); ek tur `61e0552`. Kod değişiklikleri yalnız yetkili dosyalarda; `sv-net`, tel biçimi ve ses hattı (`pipeline`) değişmedi.

**Denetim 1 (bağımsız denetçi, `a3c8a70`): FIX_REQUIRED — yalnız CI yüzünden.** Kodda kritik/yüksek bulgu yok: giriş anı, bas-konuş ön kaydı, mikrofon testi, yeniden eşleşme, başarısız oturumdan sonra yeni oturum, sustur/ses komutları, genel bas-konuş tuşu ve 30 sn sınırı yollarında düğme tutulmadan ses gönderen yol bulunmadı. Kuyruk doluyken sıra güvenli tarafta (kapı önce kapanır, susturma yeniden denenir). Ayarlar, `MediaState` duyurusu ve eşleşmiş aramalar etkilenmiyor. Hafif yoldaki Faz 1 temizliğinin motor parçası da (`96302f2..4ad8ba3`) okundu: IPv4 davranışı aynı, tel ayrıştırması değişmedi. Linux: fmt, clippy, Windows çapraz clippy temiz; test 1117/0 ×2; `call --local --backend fake --secs 10 --expect-clean` CLEAN. 13 mutanttan 9'u yakalandı.

| No | Önem | Bulgu | Karar |
|---|---|---|---|
| T022-Y1 | YÜKSEK | macOS CI: `session_ptt::provisional_quic_no_energy_at_peer_until_button_held` `AddrNotAvailable` (test 127.0.0.68/.69 kullanıyor, takma ad listesinde yoktu; koşu 50662896653) | Düzeltildi (`b83fec9`) |
| T022-O1 | ORTA | Kapı kapalıyken susturmayı/sesi açma komutu için test yok (mutant yaşadı); kod doğru | Düzeltildi (ek tur) |
| T022-O2 | ORTA | Odak kaybı ve "yalnız basılıyken" kuralı yalnız kaynak taramasıyla sınanıyor (2 mutant yaşadı); kod doğru | Düzeltildi (ek tur): karar tek saf işlevde (`vm::sas::talk_wanted`), davranış testi var |
| T022-D1 | DÜŞÜK | 30 sn sınırı dolunca yeni `true` sınırı yeniden başlatıyordu | Düzeltildi (ek tur): bırakma gelmeden yeni basış yok sayılır |
| T022-D2 | DÜŞÜK | Arkadaşın sesi kapalıyken "Mikrofonun açık" görünebiliyordu | Düzeltildi (ek tur) |
| T022-D3 | DÜŞÜK | Bırakma reddedilirse 10 ms'de bir yeniden çizim, üst sınır yok (yalnız arıza durumunda sürekli çizim) | Önce ertelendi; **düzeltildi** (Faz 2 hafif yol, `c8f3808`, 2026-12-23; CI sonucu ayrıca) |
| T022-D4 | DÜŞÜK | Girişte "önce sustur, sonra hattı başlat" sırası testle sabitlenmemişti | Düzeltildi (ek tur) |
| T022-D5 | DÜŞÜK | Susturulmuşken çelişen iki yazı birlikte görünüyordu | Düzeltildi (ek tur) |

**Denetim 2 (aynı denetçi, `61e0552`): ACCEPT.** Kritik/yüksek/orta açık yok. Bırakma yolları (odak kaybı, küçültme, tepsiye gizleme/kapama, düğme çizilmediğinde, geçici durumdan çıkış) ilk sürümle aynı. Sınır bayrağı kapıyı açık bırakamaz, yeni oturumun ilk basışını engelleyemez. Linux: fmt, clippy, Windows çapraz clippy temiz; test 1118/0 (bir kez). 8 mutanttan 5'i yakalandı; önceki turda yaşayan M4, M9b, M11 artık yakalanıyor.

| No | Önem | Bulgu | Karar |
|---|---|---|---|
| T022-D6 | DÜŞÜK | `app.rs` içinde `focused` değeri sabit `true` yapılırsa (ya da `hold_button` içinde işaretçi bilgisi sonradan ezilirse) hiçbir test düşmüyor; kod doğru | Önce ertelendi; **düzeltildi** (Faz 2 hafif yol, `c8f3808`, 2026-12-23; CI sonucu ayrıca) |
| T022-D7 | DÜŞÜK | Sınır bayrağının yeni oturuma girişte sıfırlandığını sınayan test yok; kod doğru, hata olsa kapalı tarafa düşer | Önce ertelendi; **düzeltildi** (Faz 2 hafif yol, `c8f3808`, 2026-12-23; CI sonucu ayrıca) |

**CI:** `a32dd00` koşusu 50662896653: Windows ve tedarik zinciri yeşil, macOS kırmızı (T022-Y1). `b83fec9` koşusu 51205492948: Windows ve tedarik zinciri yeşil, macOS yeni itme yüzünden iptal. `61e0552` koşusu 51210862927: **üç iş de yeşil** (Windows, macOS arm64, tedarik zinciri; 2026-12-23).

**ÇALIŞTIRILMADI / DOĞRULANMADI:** gerçek cihazda elle test T022-GC; gerçek Windows ve macOS'ta odak kaybının bırakmayı anında tetiklediği; düğmenin ekrandaki görünümü ve boyutu; gerçek donanımda karşı tarafın hiçbir şey duymadığı.

## T023 — Dar bantta düşük kademede takılma (T009-D3)

**Uygulama:** `32057ee` (birleştirme `9483e09`, taban `023ee93`). Yalnız `sv-engine/src/adapt.rs` ve iki test dosyası. Kural: kuyruk bizimse (kendi yukarı denememiz ya da yerel yol kaybıyla kanıtlı), ≥ 60 ms ise ve boşalmıyorsa bir basamak daha in; RTT tabanı kendi kuyruğumuzu "taban" diye öğrenmesin diye tutulur. Benzetimde (soyut model, hepsi benzetim) kilit bantları çözüldü: 65,0 kbps'te kuyruk 250 → 9 ms; 57,1'de kayıp %12,7 → %0,03. Kabul kriterlerindeki gevşetmeler görev dosyasında ("Entegratör kararları").

**Denetim 1 (bağımsız denetçi, `9483e09`): FIX_REQUIRED.** Yöntem: eski ve yeni denetleyici aynı ikilide, **geniş** hatların sentetik açık döngü izlerinde (RTT ve kayıp bit hızımıza tepki vermez), senaryo başına 200 tohum; gerçek ağ ölçümü değildir. Kuyruksuz kararlı hatta kararlar eskisiyle aynı. Gerçek zaman kuralları tamam (denetleyici oturum iş parçacığında, saniyede bir; sabit 30'luk dizi; panik yok). Linux: fmt, clippy temiz; test koşu 1 denetçinin kendi yükü altında 3 `sv-tools` testi düştü (tek başına 5/5 geçti), koşu 2 1131/0. 15 mutanttan 12'si yakalandı.

| No | Önem | Bulgu | Karar |
|---|---|---|---|
| T023-Y1 | YÜKSEK | Eski RTT tabanı tekrar tekrar geri yüklenebiliyor: yol değişimi (+100 ms) + %8 rastgele kayıpta geniş hat sürenin %93'ünde 24 kbps'te kalıyor (eski: %2); %5'te 503 sn | Düzeltilecek (ek tur) |
| T023-O1 | ORTA | Tek kayıp paket "kuyruk bizim" kanıtı sayılıyor: %0,2 kayıpta yol değişimi ya da başka cihazın indirmesi sırasında kalite eskisinden düşük (190/200 tohum) | Düzeltilecek (ek tur) |
| T023-O2 | ORTA | Kayıpsız, yavaş yükselen RTT (1 ms/sn, 200 sn) kanıt olmadan bit hızını düşürüyor (ortalama 64 → 57,3 kbps) | Düzeltilecek (ek tur); kural: iyi hat eskisinden kötü olmayacak, gerekirse ilgili kilit bandı kilitli bırakılır |
| T023-D1 | DÜŞÜK | Uzun Wi-Fi takılmalarında biraz kötüleşme (54,5 → 51,3 kbps; T009-D1'e ek) | Ek turdan sonra yeniden ölçülecek |
| T023-D2 | DÜŞÜK | Üç mutant yaşadı (kanıtın temizlenmesi, kuyruk boşalınca kurulumun bozulması, 80 ms eşiği) | Ek turda test eklenecek |

**Ek tur `32687e1` (birleştirme `4c774a8`):** eski taban artık geri yüklenmiyor; kanıt = süzülmüş kaybın 80‰ üstünde yerel kayıp ya da düşürme; kanıtsız yükselen taban tutması kaldırıldı; kesin sınır 40 deneme iptali. Bedel ve istisnalar görev dosyasında ("2. tur").

**Denetim 2 (aynı denetçi, `4c774a8`): ACCEPT.** Y1, O1, O2, D1, D2 kapandı (ör. yol +100 ms, %8 kayıp: 24,7 → 39,4 kbps, eski 39,6; en uzun düşük dönem 1138 → 59 sn, eski 29). 45–95 kbps taramasında (0,1 adım; 10 ve 60 dk; 100/250/500 ms tampon) **hiçbir nokta eskisinden kötü değil**; ana bantlar çözülü (57,4: 250 → 32 ms; 65,4: 250 → 8 ms). Linux: fmt, clippy temiz; test 1165/0 ×2; 15 mutanttan 14'ü yakalandı. Hepsi benzetim.

| No | Önem | Bulgu | Karar |
|---|---|---|---|
| T023-O3 | ORTA (belge) | 2. tur kararları görev dosyasında yoktu | Düzeltildi (görev dosyası "2. tur") |
| T023-D3 | DÜŞÜK | Kesin sınır deneme sayısını sınırlar, süreyi değil: kayıp her yukarı denemeye denk gelir ve RTT oynaksa düşük dönem 2766–3493 sn sürebilir (eski 80–328 sn) | **Ertelendi:** kaybın denemelerimizi neredeyse her seferinde izlemesi gerekir; bağımsız/dönemsel patlamalarda bedel ≤ 0,7 kbps. Öneri: şüpheye süre sınırı |
| T023-D4 | DÜŞÜK | "Düşürme" sayacı her zaman kendi tıkanıklığımız değil (tamponda bekleyen datagramlar, meşgul CPU'da ağ iş parçacığı gecikmesi); koddan çıkarım, canlıda üretilmedi | **Ertelendi → `sv-net` sayaç düzeltmesi ayrı iş;** aynı işaret T023'ten önce de basamak düşürüyordu |
| T023-D5 | DÜŞÜK | Küçük test boşlukları (89,4'te tampon derinliği testi yalnız yazdırıyor; 12 dk sonra yeniden kilitlenme 10 dk'lık pencerede görünmüyor; bir mutant yaşadı) ve eski yorum satırı | **Ertelendi** |
| T023-D6 | DÜŞÜK | Yol değişimi + dönemsel büyük kayıp patlaması: 53,4 → 52,0 kbps, en uzun düşük dönem 28 → 151 sn; bir kez ödenir, sonra toparlanır | Kabul (bilinen bedel) |

**CI:** `4c774a8` koşusu iptal (yeni itme); `4abf82d` koşusunda macOS `pipeline_threads::realtime_fake_devices_two_pipelines` düştü (gerçek zaman testi; T023 kodunu içermeyen dal ucu; nedeni incelenmedi). Sonraki dal ucu `bca57b8` (bu görevin son hâlini içerir) koşusu 51310360896: **üç iş de yeşil** (2026-12-23); o macOS testi bu koşuda geçti.

**ÇALIŞTIRILMADI / DOĞRULANMADI:** T023-GC (dar gerçek hat), gerçek Wi-Fi, gerçek quinn RTT/kayıp zamanlaması.

**Hafif yol `c8f3808` (T022-D3/D6/D7) için aynı denetçi: ACCEPT.** Mikrofonu açamaz, kapıyı açık bırakamaz, bırakma denemesinden erken vazgeçmez. İki düşük not (kuyruk dolu + tam zamanlamada genel bas-konuş tuşunun bir kez bırakılmış sayılması; kapalı tarafa düşer) — **ertelendi**.

## T024 — IPv6 desteği (isteğe bağlı ikinci soket)

**Uygulama:** aşama 0–B `d129f09` (birleştirme `4abf82d`), aşama C birleştirme `63f85c5`. `socket2` yalnız kenar olarak eklendi (iki kilit dosyasında tek satır; yeni paket yok). Ayar anahtarı `v6_enabled` (ayar dosyasında "ip" alt dizisini yasaklayan mevcut `sv-platform` testi yüzünden). Gerçek Windows ekran görüntüsünde (koşu 51300110063) yeni anahtar entegratörce görüldü: tasarıma uygun, adres yok.

**Denetim 1 (bağımsız denetçi, `63f85c5`): FIX_REQUIRED (küçük).** Kritik/yüksek yok. Ayar kapalıyken IPv6 soketi hiç denenmiyor; IPv4 başlangıcı, port ve STUN aynı; IPv6 bağlanma hatası IPv4'ü bozamıyor. İki kabul döngüsü aynı kapıyı, bütçeleri ve güveni paylaşıyor; davet iki sokette birlikte tek kullanımlık. IPv6 adresi yazdıran yol bulunmadı; kanarya testleri anlamlı. `cargo deny` temiz. Linux: fmt, clippy, Windows çapraz clippy temiz; test 1169/0 ×2. 23 mutanttan 20'si yakalandı. **Gerçek soketli iki IPv6 testi CI'da Windows'ta ve macOS'ta KOŞTU ve geçti** (koşu 51288145826; Windows ayrıca 51300088368) — yalnız döngü (loopback) adresinde; bu kapsayıcıda IPv6 olmadığı için burada atlandı.

| No | Önem | Bulgu | Karar |
|---|---|---|---|
| T024-O1 | ORTA | Genel IPv6 adresi taşıyan kod için "yalnız ev içi adres var / bağlanılamaz" yazıları çıkıyor (entegratörün 2 no'lu kararının sonucu); ayar kapalıyken eşin kodu için de yazı değişiyor | Düzeltilecek (ek tur): eski kural geri; yalnız kendi kodumuz için ayrı, doğru bir not |
| T024-O2 | ORTA | Elle IPv6 girişi sokete değil kayıtlı ayara bakıyor: soket açılamamışken ya da yeniden başlatılmamışken kimsenin dinlemediği adres koda giriyor | Düzeltilecek (ek tur) |
| T024-D1 | DÜŞÜK | Windows CI (63f85c5): `pipeline_quic::ptt_preroll_reaches_peer_without_sequence_gaps` düştü (zamanlamaya bağlı IPv4 döngü testi; yerelde 2 tam koşu + 3/3 tek başına geçti); nedeni kanıtlanmadı | Yeşil koşu şart; yinelerse ayrı inceleme |
| T024-D2 | DÜŞÜK | İki test boşluğu (belirli IPv4 arayüzüne bağlıyken IPv6 soketi açılmaması; ayrılmış yer kırpması) | Düzeltilecek (ek tur) |
| T024-D3 | DÜŞÜK | quinn'in kendi `max_incoming` ve tampon sınırları uç nokta başına: iki soketle iki katı (16 → 32 gelen, 64 → 128 KiB); yine sınırlı | Belgelendi (SECURITY) |
| T024-D4 | DÜŞÜK | Sınırlar /64 başına; ev kullanıcısı çoğu zaman /56–/48 denetler, yani tek saldırgan birçok önek gibi görünüp bekleyen yuvaları doldurabilir (genel 10/sn kova ve çıkarma sürer); hazır bekle açıkken port NAT'sız bir adreste sürekli dinler | Belgelendi (SECURITY, artık risk) |
| T024-D5 | DÜŞÜK | İki test bir portu bırakıp yeniden bağlıyor; koşut test araya girebilir (görülmedi) | **Ertelendi** |

**Ek tur (birleştirme `bca57b8`):** `lan_only` T024 öncesiyle birebir aynı; yalnız kendi kodumuz için ayrı not (`v6_only_external`); elle IPv6 yalnız soket `Active` iken kabul; iki test boşluğu kapandı.

**Denetim 2 (aynı denetçi, `bca57b8`): ACCEPT.** Kritik/yüksek/orta açık yok. O1, O2, D2 düzeltildi; D3, D4 belgelendi. Linux: fmt, clippy, Windows çapraz clippy, `cargo deny` temiz; test 1173/0 ×2. 10 mutanttan 9'u yakalandı.

| No | Önem | Bulgu | Karar |
|---|---|---|---|
| T024-D6 | DÜŞÜK | `ADDRESS_CODE_STUN_FAILED` "yalnız yerel adresler" diyor; kodda genel IPv6 (ya da T024'ten önce de: elle yazılmış internet adresi) varsa doğru değil; verdiği öğüt doğru | **Ertelendi** (hafif yol metin düzeltmesi) |
| T024-D7 | DÜŞÜK | Oturum başlarken yapılan yeniden denetimin (`app.rs`) testi yok; motor süzgeci bağımsız olarak korur | **Ertelendi** |

**CI:** `63f85c5` koşusu 51300088368: Windows kırmızı (T024-D1), macOS ve tedarik zinciri yeşil. `bca57b8` koşusu 51310360896: Windows ve tedarik zinciri **yeşil** (daha önce düşen `ptt_preroll…` geçti; gerçek soketli iki IPv6 testi koştu ve geçti); macOS da **yeşil** — üç iş de yeşil (2026-12-23).

**ÇALIŞTIRILMADI / DOĞRULANMADI:** gerçek IPv6 internet yolu, modem ve Windows güvenlik duvarı davranışı, geçici adres değişimi, eski sürümle uyum (T024-GC); anahtar açıkken arayüz.

## Faz 1 doğrulama koşuları (2026-12-21; bağımsız doğrulayıcı, `4296919`; **hepsi benzetim** — Linux kapsayıcı, sahte ses cihazı, gerçek ağ ve gerçek ses kartı yok)

**Gecikme aracı (`call --local --latency`):** A'nın gönderdiği sesi 1 ms'lik tıkla değiştirir ve A'nın yakalama girişinde geri dönüşünü arar; yalnız `--local` ile çalışır; ağ dahil değildir; DSP zinciri dahildir. Sahte cihaz + 30 ms sahte kablo (±10 ms belirsizlik), 20 sn, 3'er koşu: DSP yok p50 137,0 ms → hat ≈ 107 ms; `--ns light` 143,8–143,9 → ≈ 114 ms; `--ns strong` 153,8 → ≈ 124 ms; `--ns light --adapt` 134,6–151,4 (koşular arası ≈ 17 ms). Aşama aşama döküm kuramsaldır (çerçeve 20 + jitter 40 + çıkış halkası 20 + iki cihaz periyodu ≈ 20 + Opus birkaç ms). `call.exe` yalnız `sefavoice-dev-windows-x64` çıktısındadır; taşınabilir kullanıcı paketinde yoktur. Gerçek cihazda ÇALIŞTIRILMADI.

**T009-D3 (dar bantta takılma) yeniden üretimi:** soyut modelde (`bottleneck_sim` ile aynı) **aynen üretildi**: 65,0–65,8 kbps sınırda 40 kbps + FEC, 250 ms kalıcı kuyruk, %0,8–2,2 kayıp; sınır kalkınca 4 sn'de toparlanır. İnce taramada başka kilit bantları da var: 57,1–57,7 kbps (250 ms kuyruk, **%12–13 kayıp** — yeni, D3'ten kötü), 73,3–73,6, 89,4, 49,0–49,7. Örüntü: sınır bir basamağın tel hızının hemen altındaysa. Gerçek Opus'lu matris benzetiminde (tek tohum, sentetik sinyal) 65 kbps'te **üretilmedi** (48 kbps, ortalama kuyruk 25 ms); ancak 49–52 kbps'te alıcının jitter hedefi 128–178 ms'ye çıkıyor (≈ +100 ms dinleme gecikmesi). Gerçek konuşmada ve gerçek ağda durum DOĞRULANMADI. Kullanıcı etkisi (çıkarım): ≈ +210–250 ms ses gecikmesi ve aynı hattaki oyun trafiğine ≈ +250 ms ping. Algoritma bu fazda **değiştirilmedi**; bulgu açık kalır (ORTA), gerçek cihaz testi 14 ile bakılacak.

**Süreç notu:** ortak `CARGO_TARGET_DIR` farklı ağaç kopyaları arasında derleme çıktısını karıştırabiliyor (doğrulayıcının ilk test koşusu başka ağacın derlemesini kullandı; yalıtılmış koşu 1099/0). Bundan sonra bağımsız inceleme koşuları yalıtılmış derleme ayarıyla yapılır; CI sonucu belirleyicidir.

## T025 — Yapay zekâ gürültü engelleme (`Yüksek`)

**Aşama 0/0b (yalnız ölçüm aracı; bağımsız denetim yapılmadı).** Sonuç görev dosyasında.

**Aşama 1, denetim 1 (`4d83dec`, taban `8ce3ec1`): FIX_REQUIRED.** Linux: fmt, clippy, Windows çapraz clippy, `cargo deny`, `cargo audit` temiz; test 1200/0 ×2. `Ham/Hafif/Güçlü` çıktısı tabanla aynı (özellik açık ve kapalı). Gerçek zamanlı kurallar ses tarafında sağlanıyor; sessize alma/bas-konuş yolunda sızıntı bulunmadı. 18 mutanttan 5'i anlamlı biçimde hayatta kaldı (test boşluğu). CI 51710407326: Windows ve tedarik zinciri yeşil (Windows'ta 1219 test); `SefaVoice.exe` 20,7 → 57,9 MB, taşınabilir paket 8,70 → 25,87 MB; macOS paketi 7,72 → 24,68 MB.

| No | Önem | Bulgu | Karar |
|---|---|---|---|
| T025-Y1 | YÜKSEK | `tract-linalg` Windows'ta ilk model yüklemesinde `wmic` süreci başlatıyor (kaynaktan ve Linux'ta çağrı yolundan kanıt; gerçek Windows'ta gözlenmedi): pencere parlaması/odak kaybı, antivirüs sezgisi, çıplak adla süreç arama | **Düzeltildi** (`7d6e595`) |
| T025-D1 | DÜŞÜK | İş parçacığı açılamazsa yeniden denenemiyor; "yeniden seç" yazısı o durumda doğru değil | Düzeltildi (`7d6e595`) |
| T025-D2 | DÜŞÜK | Test boşlukları (5 mutant) | Düzeltildi (`7d6e595`) |
| T025-D3 | DÜŞÜK | CI'da özellik kapalı derleme yok | Düzeltildi (`7d6e595`) |
| T025-D4 | DÜŞÜK | Mikrofon testinde `Yüksek` düşünce not yok | Düzeltildi (`7d6e595`) |

**Ek tur (`7d6e595`, birleştirme `56b3692`):** `third_party/tract-linalg-0.23.12/` — crates.io paketinin kopyası (SHA-256 eski kilit satırıyla eşit), tek fark Windows `detect()` gövdesi; `[patch.crates-io]`. Windows CI'da paketlenen exe içinde `wmic` araması ve özellik kapalı derleme adımı.

**Denetim 2 (aynı denetçi, `7d6e595`): ACCEPT.** Kritik/yüksek/orta açık yok. Kopya özgün paketle karşılaştırıldı (iki fark: `src/cache.rs`, yama notu); yamalı gövde CPUID'den çekirdeğin bildirdiği önbellek boyutlarının aynısını veriyor. 61 paketin bağımsız taraması: çalışma zamanında süreç başlatma, ağ, kayıt defteri yok. Linux: fmt, clippy, Windows çapraz clippy, deny, audit temiz; test 1204/0 ×2; 12/12 mutant yakalandı; `Ham/Hafif/Güçlü` tabanla aynı. CI 51722818669 (`56b3692`): Windows (1223 test; iki yeni adım yeşil, `wmic` yok) ve tedarik zinciri **yeşil**; macOS bu kayıt yazılırken sürüyordu (test ve paketleme adımları geçmişti; iş bitmeden "yeşil" sayılmaz). `SefaVoice.exe` 57,8 MB, taşınabilir paket 25,8 MB.

| No | Önem | Bulgu | Karar |
|---|---|---|---|
| T025-D5 | DÜŞÜK | Motor bozulup yeniden seçilince düzelirse, görüşmenin/testin kalanında "bilgisayar yetişemedi" notu görünür (neden motor hatasıydı) | **Ertelendi** (yanıltıcı ama zararsız; hafif yol düzeltmesi) |
| T025-D6 | DÜŞÜK | Görüşme içi not artık "Ayarlar'dan" demiyor | **Ertelendi** (metin) |
| T025-D7 | BİLGİ | `cargo audit` yol yamalı crate'i denetlemez: `tract-linalg` güvenlik kayıtları **elle** izlenir (kopya durdukça); üst akıma bildirim yapılmadı (dış istek — kullanıcı kararı) | Kayıt |

**ÇALIŞTIRILMADI / DOĞRULANMADI:** gerçek Windows/macOS cihaz, dinleme, oyunda FPS/ping (T025-GC); üst akım lisans beyanının doğrudan okunması (denetçi erişemedi; uygulayıcı SHA-256 eşleşmesini bildirdi).

