# SefaVoice — Baş Mimar Planı (Fable) · Revizyon 4

> Durum: **PLAN — bağımsız mimari + güvenlik denetimi ve iki yeniden denetim turunun bulguları işlendi (§12). Son turdaki 1 YÜKSEK bulgunun (N7) düzeltmesi yazıldı ama bağımsızca yeniden doğrulanmadı.** Hiçbir uygulama kodu yazılmadı, hiçbir şey derlenmedi veya ölçülmedi. Bu belgedeki tüm sayılar **hedef ya da hesaplanmış tahmindir; ölçüm değildir.**

## 0. Bağlam

İki kardeşin Windows'ta oyun oynarken kullanacağı, üçüncü taraf servise/ücretli sunucuya zorunlu bağımlı olmayan, Rust-native, şifreli, düşük gecikmeli P2P sesli görüşme uygulaması. Öncelik: doğal ses → oyun ping/FPS → düşük gecikme → dayanıklılık → bağımsızlık → güvenlik → kolay kullanım.

Ortam: çalışma klasörü **boş**, git deposu ve CLAUDE.md yok → çakışacak kural yok. Bu klasör oturuma özel ve geçici; **kalıcı proje klasörünü kullanıcı seçmelidir.**

**Bu onayın kapsamı: yalnızca planlama belgelerinin (§10) yazılması. Kodlama (Faz 0 spike'ları dahil) ayrı ve açık onay gerektirir.**

## 1. Gerçekte kullanılan ajanlar

| Rol | Gerçek mekanizma | Durum |
|---|---|---|
| Fable (baş mimar) | Bu oturum (sistem bilgisine göre `claude-fable-5-2`) | Sentez, kararlar, triage |
| Audio Architect + AI/DSP Researcher | `Explore` alt ajanı, `model: opus` | Çalıştı |
| Network Architect + güvenlik araştırması | `Explore`, `model: opus` | Çalıştı |
| Windows/UI + QA/Performance + Claude Code mekanizmaları | `Explore`, `model: opus` | Çalıştı |
| Fable örneklemeli doğrulama | `web-fetch` ajanı, 10 iddia | 9 doğrulandı; wasapi-rs IAudioClient3 doğrulanamadı |
| Independent Architecture Reviewer | `Plan` ajanı, `model: opus` (kendi beyanı: `claude-opus-5-5`) | Çalıştı: 2 KRİTİK, 8 YÜKSEK, 6 ORTA, 3 DÜŞÜK |
| Security Reviewer | `Explore`, `model: opus` | Çalıştı: 3 YÜKSEK, 13 ORTA, 4 DÜŞÜK |
| Yeniden denetim (YÜKSEK+ kapanış kontrolü) | `Explore`, `model: opus` | §12.3 |
| Implementation Engineers / Code Reviewer | — | **Başlatılmadı** |

Sapma: Plan Mode eşzamanlı en çok 3 Explore ajanına izin verdiği için 6 araştırma rolü 3 ajanda birleştirildi.

## 2. Mimari kararlar (ADR özetleri → `docs/adr/`)

### ADR-001 Transport: QUIC Datagram (quinn 0.11) + rustls + `ring`
- Ses RFC 9221 datagramlarıyla, kontrol tek güvenilir çift yönlü stream'le. Kendi kriptomuz yok.
- **Doğrulandı:** `send_datagram` tampon dolunca en eski datagramı atar; `PathStats` (rtt, cwnd, kayıp); `export_keying_material`; `congestion_controller_factory`; `Endpoint::rebind`; varsayılan dış istek yok.
- **Zorunlu ayarlar:** `datagram_send_buffer_size` 1 MiB → ~3–5 frame; `send_datagram_wait` yasak; keep-alive ~5 s, idle ~15 s; **yalnızca TLS 1.3; ALPN `sefavoice/1`; 0-RTT, early data ve oturum biletleri kapalı** (her bağlantı tam el sıkışma).
- **Açık teknik risk (Faz 0 spike S2):** datagramlar tıkanıklık penceresine ve pacer'a tabidir. Kayıp/Wi-Fi takılması sonrası Cubic asgari pencereye inerse yüksek RTT'de 20 ms'lik frame'ler tutulabilir ve tampon "en eskiyi at" ile **ek kayıp** üretir. Plan: bozma katmanı altında ölçüm. **Karar kuralı:** RTT 200 ms + %5 kayıp koşulunda, ağ kaybının ötesinde gönderim tamponunda (pencere/pacer yüzünden) atılan frame oranı **> %1** ise `congestion_controller_factory` ile ses için tabanı olan (azami ses bitrate + pay) denetleyici benimsenir; değilse Cubic kalır. Sonuç ADR-001'e ek olarak işlenir.
- **Reddedilenler:** webrtc-rs / str0m (ICE+DTLS+SDP yükü; jitter buffer/codec/APM vermez); Noise + kendi paket formatı (özel güvenli transport tasarımı).
- **Fallback:** `iroh` 1.x (`Builder::empty()`, relay ve portmapper kapalı) — yalnızca kullanıcı kendi relay'ini barındırırsa. Ağ katmanı `Transport` trait'i arkasında.

### ADR-002 Bağlantı senaryoları, davet, hole punching, yeniden bağlanma
| Senaryo | Üçüncü taraf olmadan | Aşama |
|---|---|---|
| Aynı LAN | mDNS + manuel IP | MVP |
| Genel IPv4 + manuel port yönlendirme | Evet | MVP |
| İki tarafta global IPv6 | Evet; güvenlik duvarı kuralı gerekebilir | MVP (aday), punch T010 |
| Cone NAT ↔ cone NAT | İki yönlü kopyala-yapıştır davet+yanıt; kamu adresi için **isteğe bağlı, varsayılan kapalı** STUN | T010 |
| UPnP/NAT-PMP | Yalnızca her seferinde açık onayla; tek UDP portu, sınırlı kira, çıkışta silinir | T010 |
| Tek taraf simetrik NAT/CGNAT | Bazen | T010 |
| **Çift CGNAT** | **Garanti edilemez.** Çıkış: IPv6; kullanıcının kurduğu Tailscale/ZeroTier (uygulama LAN arayüzü gibi görür); kendi VPS/ev sunucusunda relay (yalnızca belgelenir) | Belge |

- **Davet içeriği:** sürüm, 16 B oturum kimliği, host Ed25519 açık anahtarı, yalnızca gerekli adres adayları, son kullanma (**varsayılan 5 dk, en çok 15 dk; ilk kullanımda biter**), 16 B tek kullanımlık sır, sağlama. base32/base64url, ~200–360 karakter. Bekleyen davetler **yalnızca bellekte** (uygulama yeniden başlarsa geçersiz); host iptal edebilir. Kısa oda kodu kullanılamaz (adres/anahtar taşımaz, buluşma sunucusu ister).
- **Pano:** davet kopyalanırken pano geçmişi ve bulut eşitlemesinden hariç tutma biçimleri ayarlanır; kullanıcıya davetin IP adresi içerdiği söylenir. (Panoyu sonradan silme önerisi reddedildi — §12.)
- **Roller ve çapraz bağlantı (tasarım; S1 ile doğrulanır):**
  - **Her uç nokta tek UDP soketinde hem sunucu hem istemci yapılandırmasına sahiptir.**
  - **Tek yönlü davet** (host erişilebilir, katılımcının adayları bilinmiyor): yalnızca katılımcı arar.
  - **İki yönlü davet ve eşleşmiş yeniden bağlantı** (iki tarafın adayları da biliniyor): **iki taraf da karşı tarafın tüm adaylarını eşzamanlı arar.** Giden QUIC Initial paketleri aynı zamanda delme probudur — birincil tasarım budur, ayrı ham prob gerekmez. Arayan taraf, TLS'te karşı tarafın anahtarını bekler (davet/yanıt kodundan ya da sabitlenmiş kayıttan bilinir).
  - **Çapraz bağlantı kuralı (her akışta geçerli):** iki bağlantı da kurulursa **açık anahtarı sözlük sırasında küçük olan tarafın başlattığı** tutulur; diğeri belirli bir hata koduyla kapatılır. Auth'u hangi bağlantı kalırsa kalsın davet rolündeki katılımcı gönderir.
  - **Yanıt kodu içeriği (iki yönlü akış):** sürüm, oturum kimliği, katılımcı açık anahtarı, katılımcı adres adayları ve bunların tümü üzerinde `HMAC(davet_sırrı, …)`. Host yanıtı yapıştırınca **iki taraf da karşı anahtarı bilir**; bu akışta hem istemci hem sunucu rolündeki doğrulayıcılar beklenen anahtarı TLS düzeyinde sabitler. "Bilinmeyen anahtar kabulü" yalnızca **tek yönlü davette host'un sunucu tarafı doğrulayıcısında** vardır.
  - **S1 geçme ölçütü:** LAN'da 100/100 eşzamanlı aramada tam olarak bir bağlantı kalır ve Auth tam bir kez başarılı olur; iki ayrı NAT arasında 15 s içinde ≥9/10 bağlantı. NAT ölçütü yalnızca test çifti §7.2 kontrolüyle **CGNAT/simetrik olmadığı doğrulanmış** iki NAT ise geçerlidir; değilse sonuç "sonuçsuz" sayılır (başarısızlık değil) ve uygun bir çift bulunana kadar yalnızca LAN ölçütü bağlayıcıdır. **Başarısızlık sırası:** (1) `AsyncUdpSocket` sarmalayıcısıyla ham prob; (2) NAT geçişi için iroh fallback'i; (3) hole punching kapsamdan çıkar — yalnızca doğrudan erişilebilir host + overlay desteklenir ve bu kullanıcıya bildirilir. **`Transport` trait'i S1'den sonra dondurulur.**
- **Yeniden bağlanma:** RFC 9000'de yalnızca istemci adres değiştirebilir; bu yüzden göçe güvenilmez. (1) Bağlıyken iki taraf güncel adres adaylarını kontrol stream'inde birbirine yollar; (2) yol ölünce **iki taraf da** karşı tarafın son bilinen tüm adaylarını eşzamanlı arar (yukarıdaki çapraz bağlantı kuralı; 0.5 s → 8 s üstel geri çekilme; **toplam pencere 60 s**); böylece tek tarafın adresi değişse bile değişmeyen tarafa ulaşılır; (3) iki adres de değiştiyse sinyalleşme kanalı kalmaz → 60 s sonunda UI'da birinci sınıf **"Yeni davet gerekli"** durumu ve yönlendirmeli akış.
- **Dinleme penceresi:** uç nokta yalnızca oda açıkken, görüşme sırasında veya yeniden bağlanma penceresinde dinler; kalıcı dinleyici yok.
- **mDNS gizliliği:** yalnızca etkin davetle hosting yapılırken yayın; örnek adı = `HMAC(davet_sırrı, "mdns")` kısaltması (yalnızca davet sahibi tanır); makine/kullanıcı adı ve anahtar yok. Katılımcı yalnızca bağlanırken sorgular.
- Uygulama firewall/UPnP/modem ayarını izinsiz asla değiştirmez.

### ADR-003 Windows ses G/Ç: `wasapi` crate (0.28) — birincil; cpal 0.18 — fallback
- Event-driven shared mode; capture/render thread'leri bizde; MMCSS bizde; cihaz bildirimleri crate'ten. `AudioBackend` trait'i + sahte cihaz.
- **Biçim uzlaşması sözleşmesi:** cihazın karışım biçimi (ör. 44.1 kHz, stereo, i16) kabul edilir; mono'ya indirme ve 48 kHz'e çevirme pipeline'da yapılır; biçim değişirse akış yeniden açılır. Exclusive mode kullanılmaz.
- Başlangıç periyodu 10 ms. IAudioClient3 düşük periyot isteğe bağlı sonraki optimizasyon (wasapi-rs desteği **doğrulanmadı**; gerekirse ham COM).
- **Ducking:** tetikleyici yalnızca kategori değil, varsayılan iletişim cihazında akış açılmasıdır. Hipotez: Communications kategorisi kullanma + `IAudioSessionControl2::SetDuckingPreference(TRUE)` (bu API sayfası **doğrulanmadı**). Default/Communications × RAW matrisi T002'de ölçülür.
- **Bluetooth:** mikrofon açılınca Windows HFP'ye geçer; engellenemez. Algıla, uyar, ayrı mikrofon öner, biçim değişimini atlat.
- Donanım çıkışından sonraki fiziksel cızırtı uygulamayla garanti olarak düzeltilemez.

### ADR-004 Codec: libopus 1.6.x (`opus` 0.4 → `opusic-sys` 0.7; derlemede cmake)
- 48 kHz mono, 20 ms, `VOIP` uygulaması, VBR, complexity 10.
- **FEC (LBRR) yalnızca SILK/hybrid modda çalışır; 64 kbps mono SILK↔CELT eşiğine yakındır ve FEC sessizce kapanabilir.** Bu yüzden iki açık profil:
  - **Kalite:** ~64 kbps, mod ne çıkarsa (büyük olasılıkla CELT/hybrid sınırı), FEC'ye güvenilmez; koruma PLC (ileride DRED).
  - **Dayanıklı:** 32–40 kbps hybrid + FEC=1 + `packet_loss_perc` ölçülen kayıptan.
  - Geçiş ölçülen kayba göre, histerezisli. FEC kurtarma için jitter buffer'da ≥1 frame gerekir.
- **T003 kapısı:** her bitrate × FEC ayarı için TOC baytından mod histogramı loglanır; profiller buna göre kesinleşir.
- DTX: varsayılan kapalı (A/B). DRED / Deep PLC / OSCE: sarmalayıcı desteği ve ağırlık gömme **doğrulanmadı** → MVP dışı, T009'da spike.

### ADR-005 DSP ve AI gürültü bastırma
- **Klasik zincir: `sonora` 0.3** (WebRTC APM saf Rust portu; AEC3, NS, AGC2, HPF; BSD-3; Windows CI'da). Risk: 2026-02'den beri var, tek bakımcı, "AI destekli" port. Fallback: `nnnoiseless` (NS), AEC'siz; son çare C++ `webrtc-audio-processing`.
- **Giden (sıra hipotez, A/B ile kesinleşir):** DC/HPF → (AEC3) → tek NS motoru → AGC2 → limiter → Opus. **Gelen:** jitter buffer → decode/FEC/PLC → (isteğe bağlı hafif işlem, varsayılan kapalı) → limiter → resample.
- **AEC referansı:** render thread'inde, cihaza yazıldığı noktada zaman damgasıyla alınır, SPSC ile TX'e gider; gecikme `IAudioClock`/akış gecikmesinden AEC3'e bildirilir. Varsayılan: **AEC kapalı + "hoparlör kullanıyorum" anahtarı** (hipotez). Hoparlörde oyun sesinin yankısı sistem loopback referansı ister — MVP dışı.
- **Kipler:** `Ham` / `Hafif` (sonora NS veya nnnoiseless) / `Yüksek (AI)`. **Bake-off'a kadar varsayılan `Hafif`.**
- **AI adayı T008 bake-off'unda seçilir. Sert ölçütler:** (1) **48 kHz tam bant çıkış** (16 kHz modeller ancak yalnızca alt bandı işleyen bant-bölme şemasıyla aday olur); (2) kod **ve ağırlık** lisansı açıkça dağıtıma uygun; (3) tract'te çalışır; (4) iki PC'de de deadline içinde.

| Aday | Ağırlık lisansı | Algoritmik gecikme | Not |
|---|---|---|---|
| DeepFilterNet3 (48 kHz) | MIT/Apache (**doğrulandı**) | **40 ms** | Yayınlanan RTF 0.19 (i5-8250U); repo 2024-10'dan beri hareketsiz; git bağımlılığı `rev` ile sabitlenir |
| FastEnhancer (48 kHz) | **Belirtilmemiş → netleşmeden dağıtılamaz** | ~10.7 ms hop | |
| GTCRN | Ayrıca belirtilmemiş | belirtilmemiş | 16 kHz olasılığı; bant-bölme gerekir |
| DPDFNet | Apache (HF kartı) | ~20 ms | Ağır; 16 kHz'de değerlendirilmiş |

- DFN3'ün 40 ms'si gecikme bütçesini zorlar; "varsayılan DFN3" hipotezi kabul edilmedi, ölçüme bırakıldı. Farklı veri kümelerindeki puanlar eşdeğer sayılmaz.
- Çift bastırma: gönderen NS uyguladıysa (kontrol kanalı bayrağı) alıcıda AI çalışmaz.
- **Çıkarım: `tract`** (saf Rust). `ort` fallback'i yalnızca statik bağlanabiliyorsa; `default-features = false` (derleme zamanı ikili indirme yok).
- **Model bütünlüğü:** her model dosyasının SHA-256'sı ikiliye gömülür; uyuşmazlıkta yüklenmez, `Hafif`e düşülür; boyut sınırı.
- **Deadline koruması:** NS frame süresi p99 bütçeyi aşarsa histerezisle `Hafif`e düş, UI'da bildir.

### ADR-006 Jitter buffer, RX saati ve kayma
- **RX saat sözleşmesi:** RX pipeline'ı **render talebiyle** sürülür — render thread'i halka alt eşiğin altına inince RX'i uyandırır; RX serbest zamanlayıcıyla çalışmaz (üçüncü saat yok). Tek `rubato` 5.1 `Async` örneği RX'te hem hız dönüşümünü hem kayma düzeltmesini yapar (seri iki resampler yok).
- MVP (T003): kendi `sv-jitter` — sıra/zaman damgası halkası, sabit hedef, geç paket atma, PLC/FEC çağrı noktaları, **DTX/susturma boşluğunu kayıptan ayıran başlık bayrağı**; sahte saatle deterministik.
- T009: uyarlamalı hedef (jitter yüzdeliği, 20–200 ms), hızlandır/yavaşlat; `neteq` 1.0.4 için 1 günlük zaman kutulu spike (Windows ve harici Opus bağlama doğrulanmadı).
- Kayma: jitter buffer doluluğu → yavaş PI → resampler oranı (±%0.1–0.5).

### ADR-007 GUI ve girdi
- **eframe/egui 0.38, `glow` renderer**; fallback ham Win32. Motor UI'dan tamamen bağımsız; UI yalnızca görünürken `request_repaint_after(250 ms)`.
- **Tray yaşam döngüsü doğrulanmadı (S3):** varsayılan yaklaşım pencereyi **gizlemek** (olay döngüsü yaşar), tray ve mesaj pompası platform thread'inde. Gizli pencere CPU hatası (egui #7776) düzeltilmiş görünüyor ama yeniden ölçülür; alternatif: küçültme veya pencereyi yok edip yeniden yaratma.
- PTT/kısayol: **Raw Input (`RIDEV_INPUTSINK`), message-only pencere, ayrı thread** (Mumble yöntemi; tuşu oyundan çalmaz; fare yan tuşları). Fallback: isteğe bağlı LL hook. **Doğrulanmadı:** `HWND_MESSAGE` ile INPUTSINK, tam ekran ve yükseltilmiş oyun davranışı, anti-cheat tutumu → T011'de gerçek oyunla test.
- **Ana süreç asla yükseltilmez** (ağ ayrıştırıcıları yüksek bütünlükte çalışmasın); yükseltilmiş oyunda PTT sınırı belgelenir.

### ADR-008 Güvenlik ve kimlik — ayrıntı §3.4 ve §6
- Ed25519 kimlik anahtarı ilk açılışta üretilir. **Kimlik anahtarı ve sabitlenmiş eş kaydı tek bir DPAPI (CurrentUser) korumalı dosyada** (`windows` crate; DPAPI bütünlük de sağlar → eş listesine elle ekleme yapılamaz). Bu depo ayrı küçük bir crate'tir: **`sv-secrets` (trait + DPAPI uygulaması + bellek içi sahte), sahibi T004** — MVP görüşmelerinde (T006/T007) anahtar korumasız kalmaz. Fallback: `keyring` 4. Sonuç: taşınabilir klasör başka PC'ye taşınırsa yeniden eşleşme gerekir.
- **İptal edilebilirlik (somut):** bekleyen daveti iptal et; "Eşi unut" (sabitlemeyi sil, **etkin görüşmeyi sonlandır**, yeniden bağlanmayı durdur); "Kimliğimi yenile" (yeniden eşleşme gerekir); kayıp/ele geçirilmiş cihazda diğer taraf eşi unutur; **en çok 1 sabitlenmiş eş** — değiştirmek açık UI onayı ister. Her biri için test.
- Telemetri yok, ses kaydı yok, varsayılan dış ağ isteği sıfır (T004'ten itibaren paket yakalamayla doğrulanır).

### ADR-009 Paketleme
Taşınabilir klasör (`SefaVoice.exe` + `models/` + `licenses/`), `+crt-static`, imzasız, `cargo-about`. **DLL arama sırası sertleştirmesi:** `/DEPENDENTLOADFLAG:0x800` + `main` başında `SetDefaultDllDirectories(SYSTEM32)`; Process Monitor ile EXE klasöründen DLL yüklenmediği test edilir. Sürüm SHA-256'ları ikinci kanaldan doğrulanır. **Risk:** Win11 Smart App Control imzasız EXE'yi engelleyebilir; Artifact Signing ABD/Kanada dışı bireylere kapalı.

### ADR-010 Loglama, hata ve panik politikası
`tracing`; RT thread'lerinden log yalnızca kilitsiz kuyrukla, RT dışı yazıcıya. Anahtar, davet, sır ve IP **hiçbir düzeyde** loglanmaz: `zeroize`/redakte eden `Debug` newtype'ları; yükü ayıklayan panik kancası; minidump yazıcısı yok. Loglar kullanıcıya özel dizinde, döndürmeli ve boyut sınırlı. Crate'ler arası yapılandırılmış hata tipleri. Ses/pipeline thread'i panikte **pipeline yeniden başlatılır**, süreç düşmez.

## 3. Sistem mimarisi

### 3.1 Workspace ve dosya sahipliği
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

### 3.2 Thread ve veri akışı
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
**Gerçek zamanlı kurallar:** callback ve sıcak yolda allocation, kilit, log, sistem çağrısı, ağ, model yükleme yok; tamponlar önceden ayrılmış ve sınırlı; debug'da `assert_no_alloc`; taşmada en eski ses atılır. TX/RX de MMCSS'e kaydedilir (DSP/AI deadline'ı en çok orada kaçar); oyun etkisi T013'te ölçülür. Süreç önceliği normal kalır.

### 3.3 Tel protokolü
- **Sürümleme:** davet sürümü + ALPN `sefavoice/1` + `Hello` sürümü/yetenekleri. Ana sürüm eşleşmezse bağlantı reddedilir; aşağı pazarlık yok.
- **Ses datagramı:** 8 B başlık (sürüm/tip, bayraklar [DTX/susturma, NS-uygulandı, FEC], 16-bit sıra no, 32-bit 48 kHz zaman damgası) + Opus yükü (≤1275 B). Sıra/zaman damgası aralık denetimi (kötü niyetli eş jitter buffer'a bellek ayırtamaz). **`Bağlı` durumundan önce gelen datagramlar atılır.**
- **Alıcı raporu:** saniyede 1 datagram.
- **Kontrol stream'i:** uzunluk önekli, ≤1 KiB/mesaj, uzunluk bellek ayırmadan önce denetlenir, mesaj hızı sınırlı; aşım bağlantıyı kapatır. Mesajlar: `Hello`, `Auth`, mute/deafen, NS bayrağı, adres adayı güncellemesi, bitrate ipucu, `Bye`.
- **Trafik bütçesi (hesaplanmış tahmin; 8 B CID varsayımı doğrulanmadı):** 20 ms'de IPv4 ≈ 89.6 kbps, IPv6 ≈ 97.6 kbps (64 kbps profilde); ters yönde ACK ≈ +10–12 kbps en kötü durum.

### 3.4 El sıkışma, yetkilendirme, eşleşme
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

### 3.5 Oturum durum makinesi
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

### 3.6 Kontrol semantiği
| Eylem | Davranış |
|---|---|
| Mute | Capture ve DSP sürer (gösterge için), **ses gönderilmez**; karşıya durum mesajı + başlıkta susturma bayrağı (jitter buffer boşluğu kayıp saymaz, PLC çalıştırmaz) |
| Deafen | Yerelde oynatma kapanır ve mute uygulanır; karşıya durum bildirilir, karşı taraf göndermeyi **durdurabilir** (bant tasarrufu) |
| PTT | Basınca ~20 ms ön-kayıt (halkadan), bırakınca ~150–200 ms kuyruk; değerler ayarlanabilir, T011'de test |
| VAD / DTX | Varsayılan sürekli gönderim; DTX isteğe bağlı (A/B) |
| NS/AI durumu | Susturma boyunca model durumu korunur, uzun sessizlikte sıfırlanır |

### 3.7 Uyarlama ve gecikme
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

## 4. Aşamalar ve görevler (hepsi **PLANNED**)

Her görev `docs/tasks/Txxx-<ad>.md` olarak kullanıcının şablonunun tüm başlıklarıyla yazılır.

**Faz 0 — T000 risk spike'ları** (atılabilir kod, `spikes/` altında, Opus yazar; arayüzler dondurulmadan **önce**):
| Spike | Soru | Mimariyi etkileyen sonuç |
|---|---|---|
| S1 | quinn tek sokette sunucu+istemci, eşzamanlı arama ile delme, çapraz bağlantı tekilleştirme + Auth | `Transport` trait'i, ADR-002 |
| S2 | Bozma altında datagram + tıkanıklık penceresi; ham açık anahtar desteği; 3–5 frame tamponda atma | ADR-001 denetleyici kararı |
| S3 | eframe gizle/göster/yok et + tray pompası; gizliyken CPU/GPU | ADR-007 |
| S4 | Opus TOC mod histogramı (bitrate × FEC × uygulama) | ADR-004 profilleri |
| S5 | sonora AEC3/NS ve DFN3'ün tract'te yüklenip gerçek zamanlı çalışması (mümkünse ikinci PC'de) | ADR-005 |
| S6 | cpal ↔ wasapi-rs loopback gecikmesi, kategori/RAW/ducking matrisi | ADR-003 |

| ID | Görev | Bağımlı | Yetkili alan |
|---|---|---|---|
| T001 | Workspace, CI, cargo-deny (`[sources]` beyaz liste, `--locked`), **`sv-core` sözleşmeleri**, tüm planlı bağımlılıklar | T000 | kök, `sv-core`, `.github/` |
| T002 | Ses G/Ç + yerel loopback + RT enstrümantasyonu | T001 | `sv-audio-io`, `sv-tools/loopback` |
| T003 | Opus, sabit jitter buffer, resampler/limiter, çevrimdışı kayıp simülasyonu | T001 | `sv-codec`, `sv-jitter`, `sv-dsp-core` |
| T004 | Kimlik, DPAPI deposu, davet, TLS doğrulayıcılar, Auth, quinn (LAN), bozma katmanı, fuzz hedefleri | T001 | `sv-net`, `sv-secrets` |
| T005 | Pipeline thread'leri + **yerel gerçek QUIC bağlantısı üzerinden** loopback (yalnızca CLI) | T002–T004 | `sv-engine/pipeline.rs`, `sv-tools/call` |
| T006 | Durum makinesi, eşleşme/SAS akışı, asgari UI; **iki PC LAN görüşmesi** | T005 | `sv-engine/session.rs`, `sv-app` (asgari) |
| T007 | İki PC internet görüşmesi (port yönlendirme / IPv6), ilk gerçek gecikme ölçümü — **M1 kapısı** | T006 | `docs/`, yalnızca bulgu düzeltmeleri |
| T008 | DSP zinciri + AI bake-off | T007 | `sv-dsp`, `sv-ai` |
| T009 | Uyarlamalı jitter/bitrate/FEC profilleri, kayma, neteq/DRED spike | T007 | `sv-jitter`, `sv-codec`, `sv-dsp-core`, `sv-engine/adapt.rs` |
| T010 | NAT geçişi: iki yönlü davet, punch, isteğe bağlı STUN, onaylı UPnP, yeniden bağlanma | T007 | `sv-net` (tümü; T004 kapalı), `sv-engine/session.rs` (T006 kapalı) |
| T011 | Windows platformu: cihaz olayları, uyku, ağ değişimi, Raw Input PTT, tray | T007 | `sv-platform`, `sv-engine/events.rs`, `sv-audio-io` olay modülü |
| T012 | Tam UI | T008–T011 | `sv-app` |
| T013 | Güvenlik sertleştirme, performans ölçümü, paketleme | T012 | paketleme; başka yerde yalnızca bulgu düzeltmesi |
| T014 | İki fiziksel PC kabul testi + soak | T013 | `docs/` |

**Paralellik:** T002 ∥ T003 ∥ T004; T007 sonrası T008 ∥ T009 ∥ T010 ∥ T011. Bu dört görevin yazma alanları ayrıktır: T008 → `sv-dsp`, `sv-ai`; T009 → `sv-jitter`, `adapt.rs`; T010 → `sv-net`, `session.rs`; T011 → `sv-platform`, `events.rs`, `sv-audio-io` olay modülü. Hiçbiri `pipeline.rs`'e yazmaz (§3.1 genişleme noktaları). **MVP = T000–T007.** M1'den önce GUI cilası ve ek filtre yok.

**M1 kapısı (T007) — geçme kuralı:** (a) §5'teki RT güvenliği ve Trafik satırları geçer; (b) T004'ün güvenlik testleri geçer; (c) iki PC arasında internet üzerinden 30 dk kesintisiz, çökmesiz çift yönlü şifreli görüşme; (d) ağızdan-kulağa gecikme ölçülüp PERFORMANCE.md'ye **kaydedilir** (bu kapıda eşik yok). **Önkoşul (T007 için engelleyici, T000–T006 için değil):** §7.2 ağ kontrolünün sonucu. En az bir tarafta port yönlendirme mümkünse ya da iki tarafta IPv6 varsa M1 doğrudan yapılır. **Çift CGNAT + IPv6 yok ise** M1'in internet ayağı kullanıcının kuracağı overlay (ör. Tailscale) üzerinden yapılır ve bu STATUS/PERFORMANCE'a açıkça yazılır; doğrudan internet bağlantısı T010 sonucuna (ya da relay'e) kalır.

**Görev döngüsü:** PLANNED → IN_PROGRESS → IMPLEMENTED → REVIEW → FIX_REQUIRED | ACCEPTED. Opus yazar/test eder; ayrı reviewer diff ve testleri bağımsız doğrular, kod değiştirmez; Fable triage eder ve düzeltmeyi Opus'a geri atar; Fable kod yazmaz. Kritik/yüksek açıkken kabul yok. Aynı görevde 3 başarısız inceleme → blocker + çözüm planı.

## 5. Kabul kriterleri (hedef; her biri sayı + yöntem + geçme kuralı)

Her kayıtta: donanım, Windows sürümü, ses cihazı, model sürümü, ağ koşulu, yöntem.

| Alan | Ölçüt | Yöntem / geçme kuralı |
|---|---|---|
| RT güvenliği | Callback'te 0 allocation; 60 dk oyun yükünde 0 underrun/overrun | `assert_no_alloc`; `DATA_DISCONTINUITY` sayacı + callback süre histogramı |
| DSP/AI | Frame süresi p99 < frame periyodunun %50'si, iki PC'de | Uygulama içi histogram; deadline miss sayısı raporlanır |
| Kayma | Jitter buffer derinliği 60 dk boyunca hedefin ±10 ms içinde | Saniyede 1 örnek log |
| Gecikme | Ağızdan-kulağa medyan; **geçme: iyi ağda ≤140 ms + ağ tek yön; esnek hedef ≤100 ms + ağ tek yön** (bkz. §3.7) | Fiziksel click yöntemi, ≥20 tekrar, medyan + yayılım; yöntem doğruluğu 0/50/100 ms enjekte gecikmeyle kalibre edilir |
| Ağ dayanıklılığı | %1/3/5/10 rastgele ve burst kayıpta: PLC ile üretilen frame oranı ≤ enjekte kayıp + 1 puan (FEC açıkken daha düşük olmalı); underrun 0; hiçbir kuyruk yapılandırılmış sınırını aşmaz; bozma kalkınca 5 s içinde hedef bitrate'e dönüş başlar | CI: tohumlu bozma katmanı + sayaç iddiaları. Ek olarak ViSQOL/SI-SDR alt eşikleri — değerleri T009'da taban ölçümünden sonra sabitlenir (**şu an tanımsız, açıkça işaretli**). Elle `clumsy` ile dinleme yalnızca bilgi amaçlı |
| Oyun | Ping ve FPS farkı gürültü tabanı içinde | Koşul başına ≥5 koşu (kapalı / açık-sessiz / açık-konuşuyor) + A/A koşularından gürültü tabanı; medyan fark ≤ gürültü tabanı. PresentMon (FPS, frametime; %1 low çevrimdışı hesaplanır), aynı sunucu/harita. +0–2 ms ping **araştırma hedefi, garanti değil** |
| UI boşta | Gizliyken UI süreci 5 dk'da tek çekirdeğin <%0.2'si, GPU etkinliği yok | PerfMon/ETW |
| Toparlanma | Cihaz çıkarma / uyku / Wi-Fi geçişinde olay anından sesin geri gelmesine <5 s | Motor durum logu zaman damgaları |
| Trafik | Ölçülen bayt/s, §3.3 tahmininin ±%15'i içinde; varsayılanda sıfır dış istek | Uygulama sayaçları + pktmon/Wireshark |
| Kalite | AI adayı varsayılan olur **ancak**: kör A/B'de 2 dinleyici (iki kardeş) × ≥10 klip çiftinde `Hafif`e karşı ≥%70 tercih/eşit, hiçbir klip "robotik" işaretlenmemiş, küme ortalamasında SI-SDR `Hafif`ten düşük değil ve deadline ölçütü iki PC'de geçiyor. Aksi halde varsayılan `Hafif` kalır | Eşleştirilmiş 48 kHz küme (fan, klavye, fare, 50 Hz, click, clipping); SI-SDR, STOI, ViSQOL, DNSMOS; NISQA ağırlıkları ticari olmayan → yalnızca iç kullanım |
| Soak | ≥3 saat görüşmede bellek büyümesi < 10 MB, çökme yok, temiz kapanış | Süreç sayaçları |

**Güvenlik testleri:** doğrulayıcı negatifleri (doğru anahtar + bozuk imza; RSA/ECDSA sertifikası; TLS 1.2 denemesi; ALPN uyuşmazlığı); eşzamanlı çift aramada tam bir bağlantının kalması; tek tarafın adresi değiştiğinde 60 s içinde yeniden bağlanma; 0-RTT/early data reddi, bilet yok; Auth'un başka bağlantıda tekrarının reddi; eşzamanlı iki katılımcıdan yalnızca biri; bekleyen-yuva işgalinde meşru yeniden bağlantının başarısı; kullanılmış/süresi geçmiş/yeniden başlatma sonrası davet reddi; Auth öncesi datagram atma; stream/pencere sınırları; el sıkışma selinde sabit bellek/CPU sınırı (**değerleri T004'te sabitlenir**); MITM düzeneğinde SAS'ların farklı çıkması; sabitlenmiş-kipte yabancı anahtar reddi; eşi unut / kimlik yenile; mDNS paket içeriği; log kanarya taraması (sahte sır/anahtar/IP enjekte edilip tüm loglarda aranır); pano biçim bayrakları; Process Monitor DLL yükleme; model özeti uyuşmazlığı reddi; `cargo-fuzz` (datagram başlığı, kontrol çerçevesi, davet çözücü) hedef başına ≥1 saat, 0 çökme, derlem CI'da regresyon.

**CI:** `cargo fmt --all -- --check`, `cargo check --workspace`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`, `cargo build --release`, `cargo deny check`, `cargo audit`; `--locked`; Actions SHA ile sabit, `permissions: read-all`. `windows-latest`'te ses cihazı varlığı **doğrulanmadı** → gerçek cihaz testleri elle; CI ile gerçek Windows sonucu ayrı raporlanır.

**Kıyas:** Mumble (Opus 40 kbps, 20 ms varsayılan) aynı donanımda. Kıyassız "Discord'dan iyi" iddiası yok.

## 6. Tehdit modeli (özet → `docs/SECURITY.md`)

| Tehdit | Önlem |
|---|---|
| Davet kanalında MITM | Kanal (ör. WhatsApp) güven çıpasıdır; **zorunlu** çift taraflı SAS onayı olmadan sabitleme yok |
| Daveti ilk okuyan saldırgan | Geçici eşleşme, onay adımı, "davet kullanılmış" hatası, 5 dk ömür, host iptali, tek eş sınırı |
| Sahte / süresi geçmiş / tekrar davet | Son kullanma, tek kullanım, bellekte tutma, oturum kimliği MAC'te |
| Üçüncü kişi | Sabitlenmiş-kipte TLS düzeyinde ret; etkin eş yerinden edilemez |
| LAN / mDNS | Yayın yalnızca hosting sırasında, tanınmaz örnek adı; karar anahtarda |
| Bozuk / aşırı büyük girdi | Uzunluk ve aralık denetimleri, fuzz; "kimliği doğrulanmış" ≠ "yetkili" ayrımı (§3.4) |
| Sel / yükseltme / yuva işgali | Retry, token bucket, IP başına sınır, kısa dinleme penceresi |
| Yerel | DPAPI dosyası (anahtar + eş kaydı), DLL arama sertleştirmesi, model özeti, yükseltme yok, tek-örnek IPC'si kullanıcı ACL'li ve davet metni kabul etmez, URL işleyici yok |
| Tedarik zinciri | Sürüm ve git `rev` sabitleme, cargo-deny kaynak beyaz listesi, yerel bağımlılıkların `build.rs` ağ erişimi incelemesi, derleme zamanı indirme yok |
| Gizlilik | Telemetri/kayıt yok; STUN açılırsa kamu IP'nin o sunucuya göründüğü söylenir |

Artık risk: doğrudan bağlantıda eşin IP'si karşı tarafa görünür; aynı Windows kullanıcısı altında çalışan kötü amaçlı yazılım anahtarı okuyabilir.

## 7. Varsayımlar ve açık riskler
1. İkinci PC donanımı bilinmiyor → kipler + deadline fallback; S5 ve T008 iki makinede.
2. İnternet türleri bilinmiyor (kullanıcı beyanı). **5 dakikalık kendi kendine kontrol (T000'dan önce önerilir):** modem arayüzündeki WAN IP ile bir "IP'm ne" sitesindeki adresi karşılaştır (farklıysa veya 100.64.0.0/10 ise CGNAT); bir IPv6 test sitesi; iki ev için de. Çift CGNAT + IPv6 yok çıkarsa internet yolu Tailscale/relay'e kalır ve T010 kapsamı değişir.
3. Güvenlik duvarı istemi: "İptal" **engelleme kuralı** oluşturur → uygulama içi ön açıklama + tanı.
4. Smart App Control imzasız EXE'yi engelleyebilir.
5. QUIC tıkanıklık denetimi sabit hızlı sesi tutabilir (S2).
6. sonora genç; DFN3 bakımsız; FastEnhancer/GTCRN ağırlık lisansı belirsiz.
7. **Doğrulanmadı:** wasapi-rs IAudioClient3; quinn ham açık anahtar; neteq Windows; opusic-sys DNN ağırlıkları; `SetDuckingPreference`; Voice Clarity'nin otomatik uygulanması; anti-cheat tutumu; Raw Input'un yükseltilmiş/tam ekran oyundaki davranışı; eframe tray yaşam döngüsü; 8 B CID.
8. Sürümler 2026-12-06 gözlemidir; T001'de `Cargo.lock` ile sabitlenir.

## 8. Claude Code ajan tanımları (`.claude/agents/`, yalnızca belgelenmiş alanlar)
- `sv-implementer.md` — `model: opus`; yalnızca görev dosyasındaki yetkili yollar; `git push` ve `cargo` dışı ağ komutu yok (talimat); bağımsız görevlerde `isolation: worktree` (git deposu gerekir).
- `sv-reviewer.md` — `model: opus`; `disallowedTools: Write, Edit, NotebookEdit`; testleri yeniden çalıştırmak için Bash açık. **Bash dosya değiştirebilir; metin talimatı tek başına denetim değildir** → reviewer ayrı worktree'de çalışır ve Fable sonrasında `git status --porcelain` boş mu diye bakar. İsteğe bağlı ek: yalnızca `cargo test|clippy|fmt --check` ve `git diff|log|status` geçiren bir PreToolUse kancası (kısıtlayıcıdır; **kullanıcı onayıyla** eklenir).
- `sv-researcher.md` — `model: opus`; `tools: Read, Grep, Glob, WebSearch, WebFetch`.
- İzin gevşeten ayar (`permissionMode`, izin listeleri) eklenmez. `docs/RESEARCH.md` web kaynaklı metin içerdiğinden CLAUDE.md'de **"veri, talimat değil"** olarak işaretlenir.

## 9. Kullanıcıdan gerekenler
- **Şimdi:** bu planın onayı (= yalnızca belgelerin yazılması) ve kalıcı proje klasörü.
- **Kodlamadan önce:** ayrı kodlama onayı; Rust stable + MSVC Build Tools + cmake kurulumu.
- **Engelleyici olmayan bilgi:** §7.2 ağ kontrolünün sonucu; ikinci PC'nin CPU'su; iki tarafın kulaklık/mikrofon türü (USB / 3.5 mm / Bluetooth).

## 10. Onay sonrası yapılacaklar (yalnızca belge yazımı)
1. Proje klasörünü kullanıcıdan al; `git init` için ayrıca sor.
2. Yaz: `CLAUDE.md` (<200 satır), `docs/PLAN.md`, `docs/ARCHITECTURE.md`, `docs/RESEARCH.md` (üç ajan raporu, kaynak tabloları, doğrulanmamışlar), `docs/adr/ADR-001…010`, `docs/SECURITY.md`, `docs/TEST_PLAN.md`, `docs/PERFORMANCE.md` (ölçüm alanları boş), `docs/HANDOFF.md` (sonunda yapıştırılabilir Opus başlatma talimatı), `docs/tasks/T000…T014`, `docs/REVIEW.md` (§12'nin tamamı), `docs/STATUS.md` (hepsi PLANNED), `.claude/agents/*.md`.
3. Doğrula: dosyalar var; her görev dosyası şablonun tüm başlıklarını içeriyor; iç bağlantılar çözülüyor; hiçbir görev PLANNED/BLOCKED dışında değil; CLAUDE.md <200 satır.
4. **Dur ve kodlama onayı iste.** İlk Opus görevi **T000 (spike'lar)**, sonra T001, sonra T002 ∥ T003 ∥ T004.

## 11. Kaynak özeti
Tam tablo `docs/RESEARCH.md`'ye girer. Ana kaynaklar: docs.rs/quinn 0.11.12, RFC 9221, RFC 9000, docs.rs/rustls 0.23 (`ServerCertVerifier`), docs.rs/iroh 1.6, github.com/algesten/str0m, github.com/webrtc-rs/webrtc, github.com/RustAudio/cpal (wasapi kaynağı), github.com/HEnquist/wasapi-rs 0.28, github.com/HEnquist/rubato 5.1, github.com/DoumanAsh/opusic-sys 0.7.9 (libopus 1.6.1), opus-codec.org 1.5 + `opus_encoder.c`, RFC 6716, github.com/dignifiedquire/sonora 0.3, github.com/Rikorose/DeepFilterNet + arXiv 2305.08227, github.com/Xiaobin-Rong/gtcrn, github.com/aask1357/fastenhancer, HF Ceva-IP/DPDFNet, github.com/sonos/tract, docs.rs/eframe 0.38 + egui #7776, Mumble `GlobalShortcut_win.cpp`/`Settings.h`, Microsoft Learn (low-latency audio, stream attenuation, Raw Input, SmartScreen, Artifact Signing, QOSSetFlow), code.claude.com/docs (sub-agents, memory, permissions).

## 12. Bağımsız denetim
Tüm bulgular, Fable kararları ve açık kalemler: [REVIEW.md](REVIEW.md).
