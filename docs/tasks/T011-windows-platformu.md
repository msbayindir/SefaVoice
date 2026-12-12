# T011 — Windows platformu: cihaz olayları, güç/ağ, PTT, tray

**Durum:** ACCEPTED (kısmi) — 2026-12-12, `main-rqaht3` `e344c2e`, CI 49038419464; gerçek donanım/oyun kriterlerinin tümü ÇALIŞTIRILMADI ([REVIEW](../REVIEW.md) T011-GC)

## Amaç
Ses cihazı değişimlerine, uyku/uyanmaya ve ağ değişimine dayanıklılık; oyun odaktayken çalışan push-to-talk ve kısayollar; tray simgesi; tek örnek.

## Kapsam dışı
Tam arayüz (T012). Yeniden bağlanma mantığı (T010 — bu görev yalnızca olay **yayar**). Otomatik başlatma (isteğe bağlı, T012).

## Önkoşullar
T007 kabul edilmiş. S3 sonucu (tray yaşam döngüsü).

## Bağımlı görevler
T007. T012 bunu bekler. T008, T009, T010 ile paralel.

## Yetkili dosyalar/modüller
`crates/sv-platform/**`, `crates/sv-engine/src/events.rs`, `crates/sv-audio-io/src/events.rs` (cihaz bildirimi modülü). `session.rs` ve `pipeline.rs`'e **yazılmaz**; `EngineEvent` ve `PipelineCommand` kullanılır.

### Kapsam ve sıra kararı (entegratör, 2026-12-12 — bağlayıcı)
Kullanıcı kararı (2026-12-12): Windows PC'ye uzun süre erişim yok; uygulama önce tamamlanır, gerçek cihaz testleri sonra topluca yapılır. "T007 kabul edilmiş" önkoşulu **kaldırıldı** (plan sapması).
- Kabul: kod + Windows CI (derleme, birim testleri, sahte olay kaynağı). Gerçek donanım/oyun kriterlerinin tümü (cihaz tak/çıkar, uyku, ağ değişimi, oyunda PTT, yükseltilmiş oyun, tray davranışı) **T011-GC** olarak kullanıcıya kalır; `ÇALIŞTIRILMADI` yazılır.
- Ek yetkili dosyalar: `crates/sv-app/src/**` (yalnız platform thread'inin başlatılması, tek örnek, tray, PTT bağlanması; PTT varsayılan **kapalı**, LL hook varsayılan kapalı), `crates/sv-platform/Cargo.toml` (yalnız zaten onaylı `windows` crate'inin feature listesi; yeni crate **yok**), `crates/sv-platform/src/lib.rs`, `crates/sv-engine/tests/**` (yalnız yeni olay testleri).
- Oturum içi entegratör onayları (2026-12-12): `crates/sv-engine/src/session.rs`'e **yalnız eklemeli** `SessionHandle::set_ptt_gate` / `set_ptt_config` / `try_set_ptt_gate` (ve gözlem için `ptt_applied`); `sv-platform/Cargo.toml`'da bağımlılıkların `cfg(windows)` altına alınması.
- Yeni bağımlılık yok; `Cargo.lock` yalnız `windows` feature'ları yüzünden değişmemeli (feature'lar kilide girmez). Değişiyorsa dur ve bildir.
- Otomatik başlatma, tuş atama arayüzü, ayar ekranı T012'dir; burada yalnız ayar dosyası alanları ve varsayılanlar.
- Bulut makinesi Linux'tur: `sv-platform`/`sv-app` burada derlenmez. Platformdan bağımsız mantık (PTT zamanlaması, olay→komut eşlemesi, ayar ayrıştırma) Linux'ta da derlenen ve test edilen modüllerde tutulur; Win32 kısmı ince bir kabuk olur. Windows derlemesi CI'da doğrulanır (entegratör push eder).

## İlgili ADR
[007](../adr/ADR-007-gui-ve-girdi.md), [003](../adr/ADR-003-windows-ses.md); [ARCHITECTURE §6, §8](../ARCHITECTURE.md)

## Beklenen davranış ve arayüz sözleşmesi
- **Platform thread'i:** message-only pencere + mesaj pompası; aşağıdakilerin hepsi burada.
- **Ses cihazı olayları:** eklendi/çıkarıldı/varsayılan değişti/biçim değişti → `EngineEvent`; motor `CihazYok` alt durumuna geçip varsayılana düşer ve akışı yeniden açar. Bluetooth uç noktası algılanırsa uyarı olayı (HFP kalite düşüşü).
- **Güç:** `WM_POWERBROADCAST` (askıya alma / otomatik devam) → olay.
- **Ağ:** bağlantı/adres değişimi bildirimi → olay.
- **PTT ve kısayollar:** Raw Input (`RIDEV_INPUTSINK`) ile klavye ve fare (yan tuşlar dahil) basma **ve bırakma**; tuşu tüketmez. PTT → `PipelineCommand` (ön-kayıt ~20 ms, kuyruk ~150–200 ms; ayarlanabilir). Mute/deafen aç-kapa kısayolları aynı yoldan.
- **Fallback (varsayılan kapalı):** ayrı thread'de LL hook; olayı hemen işçiye aktarıp döner.
- **Tray:** `tray-icon`; menü: göster, mute, deafen, çıkış; durum simgesi. S3'te seçilen pencere gizle/yok et yaklaşımı.
- **Tek örnek:** adlandırılmış mutex + kullanıcı ACL'li adlandırılmış kanal (uzak istemci reddi); yalnızca "pencereyi göster" komutu taşır, davet metni kabul etmez.
- Ayarlar `%APPDATA%\SefaVoice` altında (sır içermez); taşınabilir kip anahtarı.

## Devir ekleri (2026-12-07, bağlayıcı — T002/T005 incelemelerinden)
- **PTT:** `Controller::set_ptt_gate` kullanılır (`SessionCommand` üzerinden değil). Varsayılan kip açık mikrofondur; PTT isteğe bağlıdır.
- **Cihaz olayları:** cihaz yeniden açma (reopen) sırasında susturma açma testi (T005-D1'in T006 çözümü reopen yolunda da geçerli olmalı). T002-Y3 (2 s olaysızlıkta yanlış `DeviceLost`) ve T002-D7 izlenir.
- UI durumu `media_status().confirmed` ile gösterilir.
- **T006'dan:** WASAPI `timestamp_error` olan paket damga 0 sayılır ve tutma penceresinde atılır (T006-D2); reddedilen `engine_event` (dolu kuyruk) atılmaz, yeniden denenir (T006-D6); `confirmed` sayaç uzlaştırması (T005-D4); tray ile pencere gizliyken görüşmenin sürmesi testi.

## Güvenlik / gerçek zamanlı sınırlar
Ana süreç **asla** yükseltilmez; yükseltilmiş oyunda PTT'nin çalışmayabileceği algılanır/belgelenir. Girdi olayları yalnızca yapılandırılmış tuşlar için işlenir; tuş vuruşları kaydedilmez veya loglanmaz. Girdi thread'i ses yolunu bloke etmez. Cihaz adları loglanmaz.

## Testler ve ölçüm yöntemi
- CI: olay → komut eşlemesinin birim testleri (sahte olay kaynağı); PTT zamanlama mantığı sahte saatle.
- Elle (gerçek donanım): USB kulaklık çıkar/tak; Bluetooth bağlan/kop; varsayılan cihaz değiştir; uyku/uyanma; Wi-Fi ↔ Ethernet. Her biri için olay anı → sesin dönüşü süresi (motor logundan).
- Elle (gerçek oyun): pencereli, çerçevesiz tam ekran, özel tam ekran ve **yükseltilmiş** oyunda PTT; QPC ile basma/bırakma gecikmesi; anti-cheat'li en az bir oyunda gözlem (yalnızca kullanıcının kendi oynadığı oyunlar; sonuç "gözlem" olarak yazılır, genelleme yapılmaz).

## Kabul kriterleri
- [ ] Cihaz çıkarma / varsayılan değişimi / uyku / ağ değişiminde olay anından sesin dönmesine <5 s (elle, ortam kaydıyla); görüşme düşmüyor.
- [ ] PTT oyun odaktayken basma ve bırakmayı yakalıyor; tuş oyuna da ulaşıyor.
- [ ] Fare yan tuşu PTT olarak atanabiliyor.
- [ ] Yükseltilmiş ve özel tam ekran oyun davranışı raporda (çalıştı / çalışmadı).
- [ ] Tray'e kapatınca ses sürüyor; UI boşta ölçütü için T012'ye engel yok.
- [ ] İkinci örnek açılınca birincisi öne geliyor; kanal başka komut kabul etmiyor.
- [ ] Hiçbir log satırında tuş kodu dizisi ya da cihaz adı yok.

## Reviewer checklist
- Raw Input kaydı tüm tuşları mı dinliyor; yapılandırılmış olanlar dışında veri saklanıyor mu?
- Mesaj pompası bloke olursa motor etkileniyor mu?
- LL hook fallback'i varsayılan açık kalmış mı; hook işleyicisi uzun iş yapıyor mu?
- `session.rs`/`pipeline.rs`'e yazılmış mı?

## Geri alma yöntemi
[README](README.md).

## Rapor formatı
[README](README.md) + donanım/oyun test tablosu.

## Elle test — Windows'a dönünce (hepsi ÇALIŞTIRILMADI)
Paket: yeşil CI koşusunun `sefavoice-windows-x64` çıktısı. Bas-konuş ve kısayollar şimdilik `%APPDATA%\SefaVoice\settings.toml` içinden açılır (ayar ekranı T012).
1. Bas-konuş klavye tuşunda, sonra fare yan tuşunda: pencereli, çerçevesiz tam ekran ve özel tam ekran oyunda bas/bırak; tuş oyuna da ulaşıyor mu.
2. **Tuşu 30 s basılı tut (özellikle fare yan tuşu, FPS oyununda): ses kendiliğinden kesiliyor mu?** (Bekçi yanlış bırakma riski — en önemli bilinmeyen.) Numpad tuşunda titreme var mı.
3. Tuş basılıyken yönetici olarak çalışan bir pencereye (Görev Yöneticisi) geç, Win+L'ye bas, bir UAC penceresi aç: mikrofon ≈250 ms içinde kapanmalı.
4. Pencereyi kapat (tray'e): ses sürüyor mu; tray → Göster; programı ikinci kez aç: ilk pencere öne geliyor, ikinci kapanıyor.
5. Tray'den çık: 1 s içinde kapanıyor mu.
6. Görüşmede USB kulaklığı çıkar/tak; varsayılan cihazı değiştir; uyut/uyandır; Wi-Fi ↔ kablo: ses <5 s içinde dönüyor mu.
7. Taşınabilir kip (`SefaVoice.portable` dosyası exe yanında): `secrets.bin` yalnız `%APPDATA%\SefaVoice` altında mı.
8. Günlükte cihaz adı, tuş kodu, kullanıcı yolu geçiyor mu (geçmemeli).
