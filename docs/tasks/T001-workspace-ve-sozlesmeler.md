# T001 — Workspace, CI ve `sv-core` sözleşmeleri

**Durum:** PLANNED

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
