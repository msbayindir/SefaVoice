# T015 — macOS (Apple Silicon) deneme sürümü

**Durum:** IN_PROGRESS (2026-12-14; kullanıcı onayı: "evet başlat"; dal `main-mac-trial`)

## Amaç
Kullanıcının M1 Mac'inde açılan, Windows'taki eşle gerçek görüşme yapabilen deneme sürümü. Karar ve kapsam: [ADR-011](../adr/ADR-011-macos-deneme-surumu.md) (bağlayıcı).

## İş bölümü (iki yazar, dosyalar ayrık)
**T015-A — ses:** `crates/sv-audio-io/**` (yeni `cpal_backend.rs`: `pub struct CpalBackend` + `Default`, `AudioBackend` + `FormatProbe`; `Cargo.toml` — `cpal` macOS bağımlılığı; `lib.rs` modül satırı), `crates/sv-tools/**` (`call`/`loopback` için `--backend coreaudio`), `crates/sv-engine/src/pipeline/front.rs` ve `pipeline.rs` içinde **yalnız** cfg kolları (zaman tabanı/iş parçacığı önceliği; davranış değişikliği yok).
**T015-B — uygulama:** kök `Cargo.toml` ve `Cargo.lock` (`security-framework`), `crates/sv-secrets/**` (Anahtar Zinciri deposu), `crates/sv-platform/**` (veri/sır yolu; Windows modülleri aynı kalır), `crates/sv-app/**` (cfg düzeni, macOS `main`, pano, kapalı özellikler), `packaging/macos/**`, `.github/workflows/ci.yml` (macOS işi), `deny.toml`/`about.toml` hedefleri, `rust-toolchain.toml` (gerekirse).
Ortak sözleşme: `sv_audio_io::cpal_backend::CpalBackend::default()`; cihaz kimliği kararlı dize; cihaz-yerel hız/kanal, aralıklı (interleaved) `f32`.

## Kurallar
- CLAUDE.md'nin tümü. **Windows davranışı ve Windows CI bozulmaz** (her değişiklik cfg ile ayrılır; Windows işi yeşil kalmalı).
- Gerçek zamanlı ses kuralları CoreAudio geri çağrısında da geçerli: ayırma/kilit/log/sistem çağrısı yok; yalnız mevcut `CaptureProcessor`/`RenderProcessor` ve SPSC kuyrukları.
- Sırlar/anahtarlar/IP/cihaz kimlikleri loglanmaz; ses kaydı yok; telemetri yok.
- `unsafe` yalnız platform FFI sınırında (`// SAFETY:`).
- Yeni bağımlılık yalnız ADR-011'dekiler; başka gerekiyorsa dur ve bildir. Derleme zamanında indirme yok.
- Mac'te olmayan özellik **uydurulmaz**: arayüzde kapalı ve "Mac deneme sürümünde yok" yazar.

## Kabul kriterleri (bulutta/CI'da doğrulanabilen)
- [ ] macOS arm64 CI işi yeşil: fmt, clippy `-D warnings`, `cargo test --workspace --locked`, release derleme, `call --local --backend fake --expect-clean`.
- [ ] `SefaVoice.app` üretilir, ad-hoc imzalı (`codesign -v --strict` geçer), Info.plist anahtarları yerinde, `tar.gz` artifact; ikilide derleyen makinenin kullanıcı yolu yok.
- [ ] Windows CI işi yeşil kalır; Linux ön kapıları yeşil.
- [ ] CoreAudio arka ucu: sahte/boş CI aygıtında açılabiliyorsa duman testi (engelleyici değil, atlanabilir); açılamıyorsa ÇALIŞTIRILMADI yazılır.
- [ ] Anahtar Zinciri deposu: CI'da kaydet/oku/sil testi (geçici hizmet adıyla, temizlenir) ya da ÇALIŞTIRILMADI.

## Elle test (kullanıcı, M1 Mac — T015-GC)
macOS sürümü ve ses aygıtı kaydedilerek: indir/aç (Gatekeeper adımları); mikrofon izni; mikrofon testi ve seviye çubuğu; Windows'taki eşle internet üzerinden görüşme (davet/yanıt kodu, dört kelime); 10 dk görüşme, istatistikler; AirPods/Bluetooth; yeniden açılışta eşin hatırlanması (Anahtar Zinciri); aynı ağda görüşme (Yerel Ağ izni).

İnceleme sonrası ekler (2026-12-14): izin penceresi açıkken beklemek (5 sn sınırı ses hatası veriyor mu); akış açılınca Ses MIDI Ayarları'nda aygıt biçimi değişiyor mu (dahili, AirPods, USB kulaklık — T015-O3); görüşme sırasında kulaklığı çıkarıp takmak; yeni derleme kurulunca Anahtar Zinciri izni ve eşin hatırlanması; pencereyi kapatınca uygulamanın kapanması; açılmazsa `SEFAVOICE_RENDERER=glow` ile deneme; görüşme sırasında uyku/uyanma.

## Rapor formatı
[README](README.md).
