# T012 — Tam arayüz

**Durum:** ACCEPTED (kısmi) — 2026-12-13 (ayrıntı: REVIEW.md "T012 — Tam arayüz"; elle kontrol listesi ve T012-E açık)

## Amaç
Günlük kullanım için eksiksiz, sade ve oyun sırasında kaynak tüketmeyen arayüz.

## Kapsam dışı
Ekran paylaşımı, mesajlaşma, hesap sistemi, veritabanı. Motor davranışı değişikliği.

## Önkoşullar
T008, T009, T010, T011 kabul edilmiş.

## Bağımlı görevler
T008–T011. T013 bunu bekler.

## Yetkili dosyalar/modüller
`crates/sv-app/**`.

### Kapsam ve sıra kararı (entegratör, 2026-12-13 — bağlayıcı)
Kullanıcı kararı (2026-12-12): Windows PC'ye uzun süre erişim yok; uygulama önce tamamlanır. "T008 kabul edilmiş" önkoşulu **kademe A ile yeterli sayıldı** (plan sapması); T008 kademe B (AI, AEC) T012 ile paralel/sonra yürür.
- **Henüz var olmayan özellikler uydurulmaz:** `Yüksek (AI)` kipi ve AEC anahtarı arayüzde **gösterilmez** (ya da "henüz yok" olarak devre dışı); gelen işlem anahtarı yok; UPnP yok (T010-U). Opus profili: "otomatik" = uyarlama açık/kapalı anahtarı (`adaptive_network`).
- Kabul: kod + Windows CI. Elle kontrol listesi, DPI, gizliyken CPU/GPU ölçümü **T012-GC** olarak kullanıcıya kalır; `ÇALIŞTIRILMADI` yazılır.
- Ek yetkili dosyalar: `crates/sv-app/Cargo.toml` (yalnız `eframe`/Windows'a özgü bağımlılıkların `cfg(windows)` altına alınması; yeni crate yok, `Cargo.lock` değişmemeli) — amaç görünüm-modeli modüllerinin Linux'ta derlenip test edilmesi; `crates/sv-platform/src/settings_store.rs` (yalnız yeni ayar alanları); `crates/sv-engine/src/session.rs` **yalnız eklemeli**: salt-okunur gözlem erişimcileri ya da var olan `Controller` API'lerine komut geçişi (her biri raporda listelenir; durum makinesi, var olan imzalar ve davranış değişmez). `pipeline*`, `sv-core`, `sv-net`, `adapt.rs`, `sv-jitter`, `sv-dsp` **yasak**; sözleşme yetmiyorsa o işlev "—"/devre dışı bırakılır ve raporda istenir.
- Bu göreve devredilen açık kalemler ([REVIEW](../REVIEW.md)): T008A-F10 (kip için tek doğruluk kaynağı + kalıcılık), T006-D3, T011-D6 (geçersiz ayar dosyası uyarısı), T011-D8 (bırakma nedeni sayaçları için tanılama görünümü), T011 `hotkey_status` ipucu, yükseltilmiş ön plan ipucu, PTT tuşu atama (çalışma zamanında yeniden bağlama), bekçi/PTT ayarları.

## İlgili ADR
[007](../adr/ADR-007-gui-ve-girdi.md), [008](../adr/ADR-008-guvenlik-ve-kimlik.md), [005](../adr/ADR-005-dsp-ve-ai.md)

## Beklenen davranış ve arayüz sözleşmesi
- **Bağlantı:** oda oluştur / katıl; davet kopyala; yanıt kodu yapıştır (iki yönlü akış); eşleşmiş kişiyi ara; "Yeni davet gerekli" yönlendirmeli akışı; daveti iptal et.
- **Güven:** SAS onay ekranı; sabitlenmiş eşin parmak izi; "Eşi unut"; "Kimliğimi yenile"; davetin IP adresi içerdiği uyarısı.
- **Ses:** mikrofon ve kulaklık seçimi; mute, deafen; PTT tuşu atama (klavye/fare); konuşma göstergesi (yerel ve uzak); giriş seviye ölçeri.
- **Kalite:** giden kip (`Ham`/`Hafif`/`Yüksek`), gelen işlem (varsayılan kapalı), AEC "hoparlör kullanıyorum" anahtarı, Opus profili (otomatik/elle).
- **Mikrofon testi:** yerel kayıt-dinle; ham/işlenmiş A/B; ağ gerekmez.
- **İstatistik:** bağlantı modu (LAN/doğrudan/IPv6/delinmiş/overlay), RTT, jitter, kayıp, gerçek tel bitrate, jitter buffer derinliği, PLC oranı, deadline miss. **Yalnızca motorun gerçekten ölçtüğü değerler**; ölçülmeyen alan "—" gösterilir, uydurma değer yok. "Ağızdan-kulağa gecikme" UI'da gösterilmez (ölçülemez); RTT öyle etiketlenmez.
- **Uyarılar:** Bluetooth HFP, deadline fallback, güvenlik duvarı, yükseltilmiş oyunda PTT, Smart App Control.
- **Ağ ayarları:** STUN sunucusu (boş = kapalı), UPnP (kapalı; her kullanımda onay), elle kamu adresi/port.
- Tray'e küçültme, otomatik yeniden bağlanma göstergesi, isteğe bağlı Windows ile başlat (varsayılan kapalı).
- Görünürken istatistik için `request_repaint_after(250 ms)`; gizliyken çizim yok.

## Devir ekleri (2026-12-07, bağlayıcı — T005/T006 incelemelerinden)
- **SAS istemi (T006-D3):** istem bağlantı nesil numarasıyla eşlenir; güvenlik açısından kritik olaylar (SAS istemi, eş değiştirme uyarısı, hata) dolu kuyrukta atılmaz; `dropped_events` istatistik ekranında görünür.
- Susturma/sağırlaştırma göstergesi `media_status().confirmed` ile; reddedilen komuttan sonra UI durumu iyimser olmaz.
- Gerekirse `EngineEvent::LocalMediaState` ve `sv-net` erişimcisi için sözleşme isteği (T005-SC).

## Güvenlik / gerçek zamanlı sınırlar
UI motoru bloke etmez; uzun işler UI thread'inde yapılmaz. Davet ve SAS metinleri loglanmaz. Tehlikeli eylemler (eşi unut, kimlik yenile, UPnP) açık onay ister. Varsayılanlar güvenli: STUN/UPnP/otomatik başlat kapalı.

## Testler ve ölçüm yöntemi
- CI: görünüm-modeli birim testleri (durum → gösterilen metin/etkin düğmeler); "ölçülmemiş → —" kuralı testi.
- Elle: tüm akışların bir kez uçtan uca denenmesi (kontrol listesi raporda); DPI %100/%150; klavye ile gezinme.
- Ölçüm: UI gizliyken 5 dk CPU/GPU (PerfMon/ETW); görünür-boşta CPU.

## Kabul kriterleri
- [ ] Yukarıdaki her işlev motorun gerçek durumuna bağlı ve çalışıyor (kontrol listesi).
- [ ] Gizliyken UI 5 dk'da tek çekirdeğin <%0.2'si; GPU etkinliği yok.
- [ ] Hiçbir metrik sahte/sabit değer göstermiyor (kod incelemesi + test).
- [ ] Mikrofon testi ve ham/işlenmiş A/B ağ olmadan çalışıyor.
- [ ] Tüm yıkıcı eylemler onay istiyor.

## Reviewer checklist
- Sürekli yeniden çizim tetikleyen kod (koşulsuz `request_repaint`) var mı?
- Metriklerin her biri motor kaynağına izlenebiliyor mu?
- Hata durumları (davet hataları, cihaz yok, bağlantı yok) kullanıcıya anlaşılır mı?
- UI thread'inde bloklayan çağrı var mı?

## Geri alma yöntemi
[README](README.md). T006'nın asgari arayüzü yedek olarak korunur.

## Rapor formatı
[README](README.md) + işlev kontrol listesi.
