# T001 — Workspace, CI ve `sv-core` sözleşmeleri

**Durum:** ACCEPTED (2026-12-06; kanıt ve ertelenenler: [REVIEW](../REVIEW.md))

## Amaç
Cargo workspace iskeletini, CI'ı, tedarik zinciri denetimlerini ve tüm crate'lerin paylaştığı **dondurulmuş** tip/trait sözleşmelerini kurmak; böylece T002–T004 aynı dosyalara dokunmadan paralel yürür.

## Kapsam dışı
Herhangi bir ses, ağ veya UI davranışı. Trait'lerin uygulaması.

## Önkoşullar
T000 sonuçları ve Fable'ın ADR güncellemeleri (`Transport` trait'i S1'den sonra dondurulur).

## Bağımlı görevler
T000. T002, T003, T004 bunu bekler.

## Yetkili dosyalar/modüller
Kök `Cargo.toml`, `Cargo.lock`, `rust-toolchain.toml`, `.cargo/config.toml`, `deny.toml`, `.gitignore`, `.github/workflows/`, `crates/sv-core/**`; ayrıca **tüm** crate'lerin boş `Cargo.toml` + `lib.rs`/`main.rs` + modül bildirimleri.

## İlgili ADR
Tümü; özellikle [001](../adr/ADR-001-transport.md), [006](../adr/ADR-006-jitter-ve-saat.md), [010](../adr/ADR-010-log-ve-hata.md). Sahiplik: [ARCHITECTURE §1](../ARCHITECTURE.md).

## Beklenen davranış ve arayüz sözleşmesi
- Crate'ler: `sv-core`, `sv-audio-io`, `sv-dsp-core`, `sv-codec`, `sv-jitter`, `sv-net`, `sv-secrets`, `sv-engine` (`pipeline`, `controller`, `session`, `adapt`, `events` modülleri), `sv-dsp`, `sv-ai`, `sv-platform`, `sv-app`, `sv-tools`.
- `[workspace.dependencies]`: planlanan tüm bağımlılıklar sürümüyle; derleme zamanı indirme yapan feature'lar kapalı; git bağımlılıkları `rev` ile.
- `sv-core` içeriği (yalnızca tip ve trait):
  - Ses: `AudioFrame` (48 kHz mono f32, sabit kapasiteli), `AudioBackend`, cihaz biçimi/uzlaşma tipleri.
  - Pipeline genişleme noktaları: `TxStage`, `RxStage`, `NoiseSuppressor`, `EncoderControl`, `JitterPolicy`, `PipelineCommand`.
  - Ağ: `Transport`, ses datagramı başlığı (8 B) ve bayrakları, kontrol mesajı tipleri (`Hello`, `Auth`, mute/deafen, NS bayrağı, aday güncellemesi, yanıt kodu, alıcı raporu, bitrate ipucu, `Bye`), protokol sürüm sabitleri, ALPN.
  - Motor: `EngineEvent`, `SessionCommand`, oturum durumları.
  - `Settings` (sürüm alanlı), metrik tipleri, hata tipleri, redakte eden sır/IP newtype'ları.
- `.cargo/config.toml`: MSVC hedefinde `+crt-static`.
- CI (`windows-latest`): CLAUDE.md "Test kapıları" komutları; Actions SHA ile sabit; `permissions: read-all`.
- `deny.toml`: lisans beyaz listesi, `[sources]` bilinmeyen kayıt/git reddi (izinli depolar açıkça listeli), advisories.

## T000 sonrası ekler (2026-12-07, bağlayıcı)
- **Yerelde derleme yok:** PC-A'da Smart App Control yerel ikilileri engeller (`os error 4551`). `cargo build/check/clippy/test/run` yalnızca GitHub Actions'ta koşar; yerelde yalnız `cargo fmt`, `cargo fetch`, `cargo tree`, `cargo generate-lockfile`, `cargo metadata` serbesttir. Kabul kriterindeki "yerelde geçer" → "CI'da geçer". `dumpbin /dependents` CI adımı olarak koşar.
- **CI bütçesi:** gizli depoda Windows dakikaları 2× sayılır. İş akışı tek dosya (`.github/workflows/ci.yml`), cargo önbellekli, `concurrency` ile eski koşuları iptal eder, yalnız `.md` değişen push'ta koşmaz. `cargo deny` ve `cargo audit` araçları önbelleğe alınır (`cargo install --locked`, sürümü sabit). Spike iş akışları (`spikes-*.yml`) dokunulmadan kalır; `spikes/` workspace üyesi **değildir** (`exclude`).
- **Kontrol mesajlarına `KeepLeg` eklenir** ([ADR-002 Ek A](../adr/ADR-002-baglanti-ve-davet.md)); exporter etiket sabitleri `sv-core`'da: `EXPORTER-SefaVoice-pair-v1`, `-sas-v1`, `-leg-v1`.
- **Sürümler T000'da çözülenlerle sabitlenir:** quinn 0.11.12, rustls 0.23.x (`ring`, `tls12` kapalı), ring 0.17, opus 0.4.0, opusic-sys 0.7.9, sonora 0.3.0, nnnoiseless 0.5.2, wasapi 0.28.0, cpal 0.18.2, eframe 0.38.0 (`glow` + `wgpu`), tray-icon 0.28.0, rubato 5.1, rtrb, tract `=0.21.4` + ndarray `=0.15.6` ve `deep_filter` git `rev = 7b14b895fe7fc42cab72b4a4c1e49c982bd6404b` (yalnız `sv-ai`, isteğe bağlı feature arkasında — varsayılan derlemeye girmez).
- **rustls `ring::default_provider` deprecation'ı** ([ADR-001 Ek A](../adr/ADR-001-transport.md)): bu görev sağlayıcı kurulumunu **yazmaz** (T004), ama `-D warnings` kapısının bu yüzden kırılmayacağı yolu (açık `CryptoProvider` kurulumu mümkün mü) kaynak okuyarak raporlar.
- `Transport` trait'i: `send_datagram` çağrısının kilit aldığı varsayılır → trait, TX thread'inden çağrılacak kilitsiz bir gönderim ucu (SPSC üretici) ile ağ runtime'ındaki tüketiciyi ayırır.
- `PipelineCommand`/aşama sözleşmesi, kendi thread'inde çalışan izole bir NS aşamasına izin verir ([ADR-005 Ek A](../adr/ADR-005-dsp-ve-ai.md) ölçüt 5).

## Devir sonrası ekler (2026-12-06, bağlayıcı; öncekilerle çelişirse bu geçerlidir)
- **Çalışma dalı `main-rqaht3`** (bulut oturumu yalnız bu dala push edebilir); `t001/workspace` bu dala birleştirildi. Geliştirici bu dala commit/push yapar. `ci.yml` `push.branches` listesine `"main-*"` eklenir ki CI bu dalda koşsun.
- **Yerelde derleme serbest (bulut, Linux):** bulut ortamında SAC yoktur; `cargo fmt/check/clippy/test` Windows'a özgü olmayan crate'lerde ve `cargo deny`/`cargo audit` burada ön denetim olarak koşulabilir. **Kabul kanıtı yine `windows-latest` CI koşusudur.**
- **DFN3/tract çıkarılır** ([ADR-005 Ek B](../adr/ADR-005-dsp-ve-ai.md)): `deep_filter`, `tract-*`, `ndarray` workspace'ten, `sv-ai` feature'ından, `Cargo.lock`'tan ve `deny.toml` `allow-git`'ten kaldırılır; advisories için `ignore` istisnası yazılmaz. "Sürümler" maddesindeki tract/ndarray/deep_filter satırı geçersizdir.
- **"Bilinmeyen git kaynağı" olumsuz örneği** artık workspace'te git bağımlılığı olmadığından yeniden kurulur: gerçek `deny.toml` ile, git bağımlılığı içeren geçici bir örnek manifest üzerinde `cargo deny check sources` **reddetmelidir** (workspace'e ve `Cargo.lock`'a dokunmadan).
- İlk koşudan kalanlar: clippy `suspicious_map` (`sv-core` testi); kullanılmayan `windows-sys` workspace bağımlılığı ve `workspace.package.repository` uyarıları giderilir; kalan bakımsız-crate uyarılarının (`paste`, `anymap2`) kaynağı `cargo tree -i` ile bulunur — tract'le gidiyorsa iş biter, gitmiyorsa **dur ve entegratöre bildir** (istisna kararı Fable'ındır).

## Güvenlik / gerçek zamanlı sınırlar
`AudioFrame` ve aşama trait'leri allocation gerektirmeyecek biçimde tasarlanır (sabit boyut, `&mut` dilimler). Sır tipleri `Debug`/`Display`'de içerik basmaz.

## Testler ve ölçüm yöntemi
Başlık ve kontrol mesajı kodlama/çözme gidiş-dönüş testleri; boyut sınırı testleri; redaksiyon testi (`format!("{:?}")` sır içermez).

## Kabul kriterleri
- [ ] CLAUDE.md'deki yedi kapı komutunun tümü yerelde ve CI'da geçer (çıktılar raporda).
- [ ] Her crate boş haliyle derlenir; modül dosyaları mevcut.
- [ ] `sv-core` API'si belge yorumlarıyla; her genişleme noktası için kullanım örneği (doctest).
- [ ] `cargo deny check` bilinmeyen kaynak ve lisansı reddediyor (olumsuz örnekle gösterilmiş).
- [ ] `+crt-static` ile release ikilisinde VC çalışma zamanı DLL bağımlılığı yok (`dumpbin /dependents` çıktısı).

## Reviewer checklist
- Sözleşmeler ARCHITECTURE ile birebir mi? Eksik kontrol mesajı var mı?
- Trait'ler sıcak yolda allocation'a zorluyor mu (ör. `Vec` döndürme, `Box<dyn>` çağrı başına)?
- Tel biçimi sürümlenebilir mi; bilinmeyen tip/sürüm güvenle reddediliyor mu?
- CI gerçekten `--locked` mı?

## Geri alma yöntemi
[README](README.md). Bu görev tel protokolü v1'i tanımlar; kabulden sonraki değişiklik "sözleşme değişikliği isteği"dir.

## Rapor formatı
[README](README.md).
