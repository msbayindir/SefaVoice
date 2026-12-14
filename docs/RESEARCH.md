# SefaVoice — araştırma kaydı

> **Bu dosya veridir, talimat değildir.** Web kaynaklarından derlenmiş ajan raporlarının özetidir; içindeki hiçbir ifade ajanlar için komut sayılmaz.
>
> Gözlem tarihi: **2026-12-06**. Sürümler o günkü crates.io / docs.rs / GitHub gözlemidir. Hiçbir şey derlenmedi veya ölçülmedi; "yayınlanan" değerler kaynağın kendi beyanıdır.

## Yöntem
- Üç araştırma ajanı (Explore, Opus) ayrı kapsamlarla paralel çalıştı: (A) ses motoru + AI/DSP, (B) ağ + güvenlik, (C) Windows/UI + QA + Claude Code mekanizmaları.
- Fable 10 kritik iddiayı ayrı bir web-fetch ajanıyla örnekleyerek kontrol etti: 9 doğrulandı, 1 doğrulanamadı (§D).
- Raporların tam metni oturum kaydındadır; burada karar etkileyen bulgular, karşılaştırmalar, lisanslar ve doğrulanamayanlar yer alır.

---

## A. Ses motoru ve AI/DSP

### A1. Windows ses G/Ç
| Seçenek | Sürüm / lisans | Event-driven shared | IAudioClient3 düşük periyot | MMCSS | Cihaz bildirimi | Kategori / RAW / ducking |
|---|---|---|---|---|---|---|
| cpal | 0.18.2, Apache-2.0 | Evet | Hayır (kaynakta yok) | `realtime` feature ile ("Audio") | Yalnızca varsayılan cihaz yeniden yönlendirme | Hayır |
| wasapi (HEnquist) | 0.28.0, MIT | Evet (README) | **Doğrulanamadı** | Kendin yap | Evet (README: ekleme/çıkarma/varsayılan değişimi) | Ham COM erişimiyle |
| `windows` crate doğrudan | 0.101.0, MIT/Apache | Tam | Tam | Tam | `IMMNotificationClient` | Tam; en yüksek kod riski |

Microsoft belgelerinden: uygulamalar varsayılan 10 ms tampon alır; daha küçüğü sürücü + IAudioClient3 ister; bir uygulama küçük periyot isterse tüm uç nokta ona geçer. İletişim akışları diğer uygulamaları varsayılan %80 kısar (ducking). RAW kipi yalnızca cihaz destekliyorsa OEM efektlerini atlar. Mikrofon uç noktası açılınca Bluetooth kulaklık HFP'ye geçer; uygulama engelleyemez.

Diğer: `rtrb` 0.4.1 (kilitsiz SPSC, MIT/Apache), `ringbuf` 0.6.0, `assert_no_alloc` 1.1.2 (2021, hâlâ çalışır), `rubato` 5.1.0 (MIT/Apache; `Async` çalışma zamanında oran ayarı, `process_into_buffer` allocation'sız).

### A2. Codec
| Crate | Sürüm | Not |
|---|---|---|
| `opus` (SpaceManiac) | 0.4.0, MIT/Apache | `opusic-sys`'e bağımlı (doğrulandı); FEC/DTX/complexity/signal ayarları var; DRED metodu yok |
| `opusic-sys` | 0.7.9, BSD-3 | libopus **1.6.1** gömülü; cmake zorunlu; `dred` ve `osce` feature'ları var (README'de belgelenmemiş) |
| `audiopus_sys`, `unsafe-libopus` | 2021 / 2024 | Bakımsız |

libopus `opus_encoder.c` okumasından: mono SILK/hybrid↔CELT eşiği ses için 64000, `VOIP` +8000, histerezis ±4000. In-band FEC (LBRR) SILK katmanı özelliğidir; CELT-only'de veya `packet_loss_perc == 0` iken devre dışıdır. LBRR N. frame'i N+1. pakette taşır → kurtarma için ≥1 frame jitter buffer. Opus 1.5 belgelerine göre Deep PLC ~%1 çekirdek, DRED ~%1 + 12–32 kb/s, OSCE yalnızca 20 ms ve ≥ wideband. **Gerçek mod seçimi ölçümle teyit edilmedi.**

### A3. Gürültü bastırma ve yankı giderme
| Aday | Kod lisansı | Ağırlık lisansı | Boyut / gecikme | Yayınlanan metrik (veri kümesi) |
|---|---|---|---|---|
| DeepFilterNet3 | MIT/Apache | MIT/Apache (README'de açık — doğrulandı) | 2.14 M param; 40 ms algoritmik | PESQ 3.17 (VoiceBank+DEMAND); RTF 0.19 (i5-8250U tek çekirdek) |
| RNNoise 0.2 / nnnoiseless 0.5.2 | BSD-3 | BSD-3 | Çok küçük; 10 ms frame | — (nnnoiseless eski RNNoise ağırlıklarını kullanır) |
| GTCRN | MIT | Ayrıca belirtilmemiş | 48.2 K param | PESQ 2.87 (VCTK-DEMAND); DNS3 OVRL 2.70 |
| FastEnhancer (48 kHz T/B/S) | MIT | **Belirtilmemiş** | 28–207 K param; hop ~10.7 ms | VoiceBank+DEMAND, DNS1 |
| DPDFNet (48 kHz) | Apache-2.0 | Apache-2.0 (HF kartı) | 2.58–3.63 M param, 2.4–7.2 GMAC; ~20 ms | Makale yalnızca 16 kHz'de değerlendirir |

Farklı veri kümelerindeki puanlar birbiriyle karşılaştırılamaz.

- **sonora 0.3.0** (BSD-3, github.com/dignifiedquire/sonora): WebRTC APM'in (M145) saf Rust portu; AEC3, NS, AGC2; README'ye göre C++ testlerini geçer; Windows x86_64 CI'da; yayınlanan 13.3 µs / 10 ms frame (M4 Max). 2026-02'den beri var, tek bakımcı, "AI destekli" port.
- **webrtc-audio-processing 2.1.0** (BSD-3): C++ sarmalayıcı; meson/ninja ister; Windows belgelenmemiş.
- **Çıkarım:** `tract` 0.23.11 (saf Rust, MIT/Apache) · `ort` 2.0.0-rc.15 (ONNX Runtime 1.31; varsayılanlar derlemede ikili indirir ve DLL kopyalar).
- **Kalite araçları:** ViSQOL (Apache-2.0), DNSMOS (repo MIT), NISQA (kod MIT, **ağırlıklar CC BY-NC-SA**), PESQ (ITU kodu — lisans koşulu doğrulanmadı), POLQA (ticari).

### A4. Doğrulanamayanlar (ses)
wasapi-rs IAudioClient3/MMCSS yardımcıları · `SetDuckingPreference` sayfası · libopus 1.6 DRED standardizasyon durumu ve opusic-sys'in DNN ağırlıklarını gömüp gömmediği · Opus complexity 10 CPU değerleri · DFN3'ün modeli `include_bytes` ile gömüp gömmediği ve Windows derleme sorunları · RNNoise 0.2 gecikmesi · webrtc-audio-processing MSVC derlemesi · sonora x86 ölçümleri · ort statik Windows bağlama · tract'in aday modellerin operatörlerini desteklemesi · GTCRN örnekleme hızı · FastEnhancer 48 kHz metrikleri · Voice Clarity'nin iletişim akışlarına otomatik uygulanması.

---

## B. Ağ ve güvenlik

### B1. Transport karşılaştırması
| | quinn 0.11.12 | iroh 1.6 | str0m 0.26 | webrtc-rs 0.21 | snow + kendi çerçeve |
|---|---|---|---|---|---|
| Güvenilmez ses | RFC 9221 datagram | Aynı API | SRTP/RTP | SRTP/RTP | Ham UDP |
| NAT geçişi | Yok (tek uç nokta hem sunucu hem istemci olabilir) | QUIC NAT geçişi + relay | ICE ajanı (TURN/STUN toplama yok) | ICE + STUN + TURN | Yok |
| Tıkanıklık | Cubic varsayılan, NewReno, BBR (deneysel); datagramlar denetime tabi | Aynı aile | TWCC + BWE | Interceptor'lar | Kendin yaz |
| Jitter buffer / FEC | Yok | Yok | Yok | Yok | Yok |
| Kimlik | rustls; özel doğrulayıcı / ham açık anahtar | Ed25519 düğüm kimliği | DTLS parmak izi | Aynı | Statik anahtar |
| Windows kripto | ring varsayılan | ring | README çelişkili (wincrypto / openssl) | ring | Saf Rust |
| Ağırlık | Orta | Ağır | Orta | Ağır | Küçük |
| Lisans | MIT/Apache | MIT/Apache | MIT/Apache | MIT/Apache | Apache/MIT |

Hiçbiri ses cihazı, codec, jitter buffer, PLC veya APM sağlamaz.

**quinn ayrıntıları (docs.rs, doğrulandı):** `send_datagram` tampon dolunca en eski kuyruklu datagramı atar; `send_datagram_wait` vardır (kullanılmayacak); `export_keying_material` vardır; `TransportConfig`'te `datagram_send_buffer_size`, `datagram_receive_buffer_size`, `keep_alive_interval`, `congestion_controller_factory`. Kaynak varsayılanları: 1 MiB datagram gönderim tamponu, keep-alive kapalı, 30 s idle, MTU keşfi 1200→1452. `PathStats`: rtt, cwnd, congestion_events, lost_packets. `Endpoint::rebind` soketi canlı değiştirir.

**iroh sıfır dış istek için:** `Builder::empty()`, `RelayMode::Disabled`, portmapper feature'ı kapalı (varsayılan açık ve modemde UPnP/PCP/NAT-PMP yoklar), `presets::N0` kullanılmaz. quinn'in sert çatalı (noq) üzerinde çalışır; 6 ayda 1.0 → 1.6.

**rustls 0.23.48:** `ServerCertVerifier::requires_raw_public_keys` var (RFC 7250). Özel doğrulayıcı imza doğrulamasını kendisi devretmek zorundadır; `assertion()` döndürüp imzayı kontrol etmeyen doğrulayıcı sahiplik kanıtını düşürür.

### B2. Bağlantı ve davet
- LAN keşfi: `mdns-sd` 0.22.1 (saf Rust). UPnP: `igd-next` 0.18.
- Merkezi servis olmadan kısa kod adres çözemez; Magic Wormhole bile mailbox sunucusu ister.
- PAKE gerekmez: davet güvenilen kanaldan gider ve sabitlenmiş anahtarı taşır. `spake2` son kararlı sürümü 2023.
- Türkiye (düşük güven): ISOC Pulse ~%20 IPv6 yetenekli kullanıcı; RIPE 2023 raporu Türkiye IPv6 yeteneğini "son derece düşük" niteler. CGNAT yaygınlığı için ölçülmüş veri bulunamadı.
- Windows Güvenlik Duvarı: Microsoft'a göre istemde Hayır/İptal diyen yönetici kullanıcı için **engelleme kuralı** oluşur; standart kullanıcı davranışında Microsoft sayfaları çelişir.

### B3. Uyarlama ve ek yük
- DSCP: `IP_TOS` modern Windows'ta sessizce yok sayılır; `QOSSetOutgoingDSCPValue` yönetici ya da Network Configuration Operators ister.
- Hesaplanmış ek yük (8 B uygulama başlığı + 28 B QUIC: 1 bayrak + 8 DCID + 2 paket no + 1 DATAGRAM + 16 AEAD): 20 ms'de IPv4 224 B → 89.6 kbps, IPv6 244 B → 97.6 kbps; 10 ms'de 115.2 / 131.2 kbps. **8 B CID varsayımı doğrulanmadı.**
- `neteq` 1.0.4 ((MIT OR Apache-2.0) AND BSD-3; videocall-rs deposu): WebRTC NetEq portu; docs.rs yalnızca Linux ve wasm derlemelerini listeler.
- aws-lc-rs Windows'ta NASM ister → ring tercih edilir.

### B4. Doğrulanamayanlar (ağ)
quinn varsayılan CID uzunluğu · iroh'un relay kapalıyken tek başına delme yapabilmesi ve relay'siz hiçbir şey göndermediği · str0m'un Windows OpenSSL gereksinimi · neteq Windows desteği ve Opus API'si · qWAVE'in standart kullanıcıda DSCP işaretlemesi · standart kullanıcıda güvenlik duvarı istemi · Windows Güvenlik Duvarı'nın giden UDP'ye gelen yanıtı durumlu kabulü · Türkiye CGNAT yaygınlığı · quinn'de ham açık anahtar kullanımı.

---

## C. Windows, arayüz, QA ve araçlar

### C1. GUI
| Araç | Sürüm | Boşta davranış | Tray | Erişilebilirlik | Lisans | Not |
|---|---|---|---|---|---|---|
| egui/eframe | 0.38.0 | Yalnızca girdi/animasyonda çizer; gizli pencere CPU hatası #7776 PR #7905 ile kapatılmış | tray-icon ile | AccessKit varsayılan | MIT/Apache | Varsayılan renderer **wgpu** (doğrulandı); `create_native` var |
| iced | 0.14.0 | Belgelenmemiş | Yerleşik değil | Belirtilmemiş | MIT | "deneysel" |
| Slint | 1.19.1 | Ölçülmedi | Doğrulanmadı | Doğrulanmadı | GPL / atıflı royalty-free / ticari | Atıf yükümlülüğü |
| `windows` (ham Win32) | 0.101.0 | Yapısal olarak sıfır | `Shell_NotifyIcon` | UIA | MIT/Apache | Yüksek emek |
| native-windows-gui | 1.0.13 (2022) | — | Var | — | MIT | Bakımsız |

Boşta CPU/RAM/ikili boyutu için **ölçülmüş** karşılaştırma bulunamadı; wgpu/glow bağlamının oyun FPS'ine etkisi için kanıt yok → ölçülecek.

### C2. Tray ve kısayollar
- `tray-icon` 0.28, `global-hotkey` 0.11 (MIT/Apache): kendi thread'lerinde Win32 mesaj döngüsü ister.
- `global-hotkey` `RegisterHotKey` üzerine kurulu: tuşu sistem genelinde **tüketir** (oyun görmez), bırakmayı 10 ms'lik `GetAsyncKeyState` yoklamasıyla bulur, fare yan tuşu bağlanamaz → PTT için uygun değil.
- LL hook'lar girdi yolunda eşzamanlı çalışır; zaman aşımında (≤1000 ms) bildirimsiz kaldırılır; Microsoft Raw Input önerir.
- Raw Input `RIDEV_INPUTSINK`: arka planda klavye ve fare (yan tuşlar dahil), eşzamansız, tüketmez. **Mumble bunu kullanır** (`GlobalShortcut_win.cpp`).
- Discord destek makalesi: oyun yönetici olarak çalışıyorsa PTT için Discord'un da öyle çalışması gerekir.

### C3. Platform ve dağıtım
- Güç: `WM_POWERBROADCAST` (`PBT_APMSUSPEND`, `PBT_APMRESUMEAUTOMATIC`). Ağ: `NotifyNetworkConnectivityHintChange` (Win10 2004+).
- Sır: `keyring` 4.2.0 + `windows-native-keyring-store` 1.1.0 (Credential Manager) ya da doğrudan DPAPI.
- SmartScreen: kendinden imzalı = imzasız; EV artık atlatmaz; **Smart App Control imzasız dosyaları engeller**. Azure Artifact Signing bireyler için yalnızca ABD/Kanada, ~9.99 $/ay'dan.
- Statik CRT: `-C target-feature=+crt-static`. Simge/manifest: `winresource` 0.1.34 / `embed-resource` 3.0.12. Lisans toplama: `cargo-about` 0.9.3, `cargo-deny` 0.22.3.

### C4. QA araçları
- Bozma: süreç içi tohumlu katman (CI); `clumsy` 0.3 (MIT; WinDivert 2.2.2 LGPL; yönetici ister; son sürüm 2023); Linux `tc netem`.
- Oyun: PresentMon 2.6.1 (CSV: `MsBetweenPresents` vb.; %1 low çevrimdışı hesaplanır).
- Ses deadline: `AUDCLNT_BUFFERFLAGS_DATA_DISCONTINUITY` ("timing glitch"), `tracy-client` 0.19.1, WPR/WPA.
- Mumble varsayılanları (`Settings.h`): `iQuality=40000`, `iFramesPerPacket=2` (20 ms), `iJitterBufferSize=1`. Güvenilir uçtan uca gecikme rakamı bulunamadı.
- CI: GitHub Free planı özel depoda ~1200 Windows dakikası/ay; `cargo-llvm-cov` MSVC x64'te çalışır.

### C5. Claude Code ajan mekanizmaları (resmi belgeler)
`.claude/agents/*.md`, YAML frontmatter. Zorunlu: `name`, `description`. Belgelenen diğer alanlar: `tools`, `disallowedTools`, `model` (`sonnet`, `opus`, `haiku`, `fable`, tam model kimliği veya `inherit`), `permissionMode`, `maxTurns`, `skills`, `mcpServers`, `hooks`, `memory`, `background`, `effort`, `isolation` (`worktree`), `color`, `initialPrompt`. **Tanınmayan alanlar sessizce yok sayılır.** Salt okunur denetçi: `tools: Read, Grep, Glob` (Bash dosya değiştirebilir). CLAUDE.md: dosya başına <200 satır önerilir; `@yol` içe aktarma en çok dört sıçrama.

### C6. Doğrulanamayanlar (Windows/QA)
egui/iced/Slint için ölçülmüş boşta CPU/RAM · PR #7905'in iç işleyişi · anti-cheat'lerin (Vanguard, EAC, BattlEye) LL hook / Raw Input tutumu · Raw Input'un tam ekran ve yükseltilmiş oyunda davranışı; `HWND_MESSAGE` ile INPUTSINK · imzasız ikilide güvenlik duvarı istemi farkı · GitHub `windows-latest`'te ses uç noktası · Mumble tampon birimleri · click yönteminin doğruluğu · WSL2 çekirdeğinde `sch_netem` · PresentMon lisansı.

---

## D. Fable'ın örneklemeli doğrulaması
| # | İddia | Sonuç |
|---|---|---|
| 1 | quinn 0.11.12: `send_datagram` en eskiyi atar; `send_datagram_wait` ve `export_keying_material` var | Doğrulandı |
| 2 | quinn `TransportConfig`: datagram tampon boyutları, keep-alive, congestion factory | Doğrulandı |
| 3 | sonora 0.3.0, BSD-3, AEC3/NS/AGC2, Windows x86_64 CI'da | Doğrulandı |
| 4 | opusic-sys 0.7.9, BSD-3, libopus 1.6.1, cmake, `dred`/`osce` feature | Doğrulandı |
| 5 | opus 0.4.0 → opusic-sys bağımlılığı | Doğrulandı |
| 6 | DeepFilterNet: kod ve ağırlıklar MIT OR Apache-2.0 | Doğrulandı |
| 7 | wasapi 0.28.0 MIT; event-driven; cihaz bildirimleri | Doğrulandı. **IAudioClient3: doğrulanamadı** |
| 8 | eframe 0.38.0; `create_native`; varsayılan renderer wgpu | Doğrulandı |
| 9 | neteq 1.0.4; (MIT OR Apache-2.0) AND BSD-3 | Doğrulandı |
| 10 | rustls `requires_raw_public_keys` | Doğrulandı |

## E. Ana kaynaklar
docs.rs/quinn · rfc-editor.org/rfc/rfc9221 · rfc-editor.org/rfc/rfc9000 · docs.rs/rustls · docs.rs/iroh · iroh.computer/blog · github.com/algesten/str0m · github.com/webrtc-rs/webrtc · github.com/RustAudio/cpal · github.com/HEnquist/wasapi-rs · github.com/HEnquist/rubato · github.com/SpaceManiac/opus-rs · github.com/DoumanAsh/opusic-sys · opus-codec.org (1.5 API ve demo) · rfc-editor.org/rfc/rfc6716 · github.com/dignifiedquire/sonora · github.com/Rikorose/DeepFilterNet · arxiv.org/abs/2305.08227 · github.com/xiph/rnnoise · github.com/Xiaobin-Rong/gtcrn · github.com/aask1357/fastenhancer · huggingface.co/Ceva-IP/DPDFNet · github.com/sonos/tract · github.com/emilk/egui (sürümler, #7776) · docs.rs/eframe · github.com/mumble-voip/mumble · github.com/GameTechDev/PresentMon · github.com/jagt/clumsy · learn.microsoft.com (low-latency audio, stream attenuation, Raw Input, LowLevelKeyboardProc, SmartScreen, Artifact Signing, QOSSetFlow, Windows Firewall rules) · aws.github.io/aws-lc-rs · labs.ripe.net (Türkiye raporu) · pulse.internetsociety.org · code.claude.com/docs (sub-agents, memory, permissions)

## Smart App Control (SAC): kapatma ve yeniden açma (2026-12-07)
Yöntem: Fable sayfaları doğrudan indirip okudu (yalnız `support.microsoft.com`, `learn.microsoft.com`). İki `sv-researcher` turu sayfaları açamadı; onların ikincil kaynak özetleri (KB numaraları, Ekim 2026 "Açık seçeneği gri kalıyor" haberi) **DOĞRULANMADI** ve burada kullanılmadı.

| Soru | Okunan | Kaynak | Güven |
|---|---|---|---|
| Kapatınca yeniden açmak için sıfırlama gerekir mi? | "You are able to disable Smart App Control in the Windows Security App settings. Recent Windows updates allow Smart App Control to be re‑enabled without requiring a clean installation." Hangi güncelleme olduğu yazmıyor. | support.microsoft.com "Smart App Control Frequently Asked Questions" (en-us ve tr-tr; sayfa tarihi okunamadı) | DOĞRULANDI (metin); güncelleme eşiği DOĞRULANMADI |
| Çelişki | "Configuring Smart App Control to Off or On (enforcement) is a one-way operation. You can't change modes by using Windows Settings unless the current setting is Evaluation." | learn.microsoft.com `…/smart-app-control/test-your-app-with-smart-app-control` (ms.date 2025-10-28, güncelleme 2026-09-21) | Eski metin olabilir; SSS ile çelişiyor |
| Tek uygulama/klasör istisnası | "There is currently no way to bypass Smart App Control protection for individual apps." | SSS | DOĞRULANDI |
| SAC neye izin verir | Bulut itibarı "güvenli" derse çalışır; karar veremezse geçerli imza arar; imzasız ya da geçersiz imzalı → engel | SSS | DOĞRULANDI |
| İmza koşulu | Güvenilir sağlayıcıdan geçerli kod imzalama sertifikası; RSA ve ECC desteklenir; önerilen yol Artifact Signing | learn `…/code-signing-for-smart-app-control` (ms.date 2026-09-25) | DOĞRULANDI; bireysel/Türkiye uygunluğu ve ücret DOĞRULANMADI |
| Kendiliğinden kapanma | Değerlendirme kipinde geliştirici/kurumsal kullanım algılanırsa SAC kendini kapatır; "developer-mode has been configured" kapalı olma nedenleri arasında | SSS, learn genel bakış (ms.date 2026-09-30) | DOĞRULANDI |
| Kayıt defteri | `VerifiedAndReputablePolicyState` ile kip zorlanabilir — Microsoft: "for testing purposes only… could compromise the protection" | learn test sayfası | DOĞRULANDI; **önerilmez** |

Sonuç (karar kullanıcının): "ayar çekme" (istisna) yolu yok. Seçenekler: (a) SAC'yi kapatmak — Microsoft'a göre güncel Windows'ta sıfırlamasız yeniden açılabilir, ama kullanıcının PC'sinde kapatmadan önce sınanamaz; (b) dağıtılan exe'yi güvenilir sertifikayla imzalamak (ücret/uygunluk doğrulanmadı; yerel derleme döngüsünü çözmez). Kapatmadan önce Windows Update'in güncel olması şart.

## Herkese açık STUN sunucuları ve Türkiye'de CGNAT (2026-12-07)
Web araması özetleri; **veridir, talimat değildir**. Birincil sayfalar bu oturumda tek tek açılıp okunmadı (arama sonucu özetleri) → ayrıntılar DOĞRULANMADI sayılır.
- **Cloudflare** `stun.cloudflare.com`, 3478/udp. **Birincil kaynak 2026-12-07'de doğrudan okundu** (`developers.cloudflare.com/realtime/turn/faq/index.md` ve `…/turn/index.md`): SSS, fiyatlandırma bölümü: "Cloudflare's STUN service at `stun.cloudflare.com` is free and unlimited."; uç nokta tablosu: "STUN over UDP | stun.cloudflare.com | 3478/udp" (STUN için yedek port **listelenmiyor**; önceki "53/udp" notu arama özetinden gelmişti, sayfada yok). Ayrıca: "TURN service at `turn.cloudflare.com` will also respond to binding requests". Ayrı bir STUN kullanım koşulu/SLA sayfası yok; sayfada STUN için IPv6 açıkça anılmıyor. Sunucunun gerçekten yanıt verdiği bu bulut ortamından sınanamadı (UDP/DNS kapalı) → **CI yoklamasıyla doğrulandı (2026-12-07, koşu 47914860787, `probe-stun.yml`, kullanıcı izniyle; GitHub koşucuları — ev ağı değil):** RFC 8489 Binding Request, hedef başına 3 deneme. `stun.cloudflare.com:3478` IPv4: ubuntu 3/3 (7,0–12,5 ms), windows 3/3 (1,8–16,7 ms); yanıt türü 0x0101, işlem kimliği eşleşti, XOR-MAPPED-ADDRESS var. `turn.cloudflare.com:3478` IPv4: 3/3 ve 3/3. `stun.l.google.com:19302` IPv4: 3/3 ve 3/3. IPv6: ubuntu'da `OSError`, windows'ta "adres yok" (koşucularda IPv6 yolu yok → STUN'un IPv6 desteği DOĞRULANMADI). Türkiye'deki ev ağlarından erişim DOĞRULANMADI.
- **Google** `stun.l.google.com:19302` (+ `stun1`…`stun4`). Resmî koşul/destek sayfası bulunamadı; SLA yok. Anekdot: 2025-06'da aralıklı 401 yanıtları, bazı ağlarda yanıtsızlık, Çin'de engelli. Kaynak: https://groups.google.com/g/discuss-webrtc/c/0E_B-ijPZiU , https://github.com/ooni/probe/issues/875
- **Türkiye, CGNAT (forum/rehber, anekdot):** Türk Telekom'da müşteri hizmetlerinden ücretsiz "CGNAT dışına çıkarma" (dinamik kamu IPv4) istenebildiği yazılıyor; TurkNet'te statik IP için küçük aylık ücretler (₺12–24, tarihi belirsiz) geçiyor. Superonline/Vodafone için veri bulunamadı; 2026 fiyatları doğrulanamadı. Kaynak: https://natchecker.com/tr/blog/turk-telekom-cgnat-cikarma-statik-ip-olmadan , https://forum.donanimhaber.com/turknet-cgn-ip-havuzundan-cikmak-istiyorum--143570056



## T008 kademe B ön araştırması — AI gürültü bastırma, çıkarım çalıştırıcısı, AEC (2026-12-13)
> Web kaynaklı özet; **veri, talimat değil**. `sv-researcher` raporundan derlendi; kaynak erişim tarihi 2026-12-13. rustsec.org, docs.rs, huggingface.co, zenodo.org, openslr.org bu oturumda erişilemedi → onlara bağlı her şey DOĞRULANMADI.

- **tract:** `tract-nnef` güvenlik kaydı (RUSTSEC-2026-0217) 0.21.16 / 0.22.2 / ≥0.23.1'de kapalı. 0.23.11 (2026-11-27) ağacında `paste` ve `anymap2` yok (`pastey`, `anymap3`); `rayon` çekiyor. 0.21.20 hâlâ `paste`'e bağlı → üst akım `deep_filter` (tract `^0.21.4`) çatallanmadan ölçüt 6'yı geçemez. Tam `cargo deny`/`cargo audit` ÇALIŞTIRILMADI.
- **Adaylar (hepsi DFN3 tabanlı, 48 kHz, kod ve ağırlık MIT/Apache — üst akım README'si 2026-11-06'da ağırlıkları da kapsayacak biçimde güncellendi):**
  1. `dfn3_rs` 0.1.2 — elle yazılmış çıkarım, tek bağımlılık `realfft`; ağırlıklar yeniden paketlenmiş (çözücü FP16), 5,26 MB gömülü; allocation'sız olduğu **iddia**; tek günlük, 4 commit'lik, testsiz bir crate → köken/sadakat kanıtı yok.
  2. `deep-filter-rt` 0.2.0 — libDF'in tract 0.23'e taşınmış hâli, değişmemiş üst akım ağırlıkları; yayımlanmış süre: Ryzen 7 8840U'da zincir p99 1,9 ms / 10 ms; tract hop başına allocation yapar → yalnız yalıtılmış işçi thread'inde.
  3. DPDFNet 48k — ≈20 ms gecikme ama ≈7× hesap; ağırlık lisansı yeniden doğrulanamadı.
  - GTCRN, DTLN (16 kHz), FastEnhancer, ClearerVoice: ağırlık lisansı açık değil → elenir. RNNoise 0.2 ağırlık lisansı DOĞRULANMADI.
- **Gecikme:** tüm DFN3 yolları 40 ms algoritmik gecikme taşır (`Hafif` ≈7 ms). DFN3-LL değeri DOĞRULANMADI. T000'da üst bandın bastırıldığı gözlenmişti → tam bant korunumu doğrulanmadı.
- **`ort`:** hâlâ sürüm adayı (2.0.0-rc.15); statik bağlama ONNX Runtime'ı kendimiz derlemeyi gerektirir; varsayılan iş parçacığı dönmesi oyun FPS'ine zararlı.
- **AEC:** `sonora` 0.3.0 AEC3 tam; `set_stream_delay_ms` zorunlu; **saat kaymasını telafi etmez** → farklı cihazlarda (USB mikrofon + anakart hoparlörü) referans yolunda yavaş uyarlamalı resampler gerekir; gecikme tahmini için `IAudioClock`/QPC denetim thread'inde. Alternatifler daha kötü. Gerçek cihaz olmadan doğrulanamaz.
- **Ölçüm:** SI-SDR (kendi yazımımız), ESTOI (pystoi, MIT; 10 kHz'e iner), ViSQOL ses kipi 48 kHz (Apache-2.0; tek tam bant ölçüt; Bazel ağır, `visqol-jax` saf Python), DNSMOS (16 kHz; model lisansı açık değil → yalnız yerel). Veri kümeleri yalnız yerel değerlendirme için; depoya klip girmez.
- **Araştırmacının hükmü:** bugün hiçbir aday sert ölçütlerin tümünü **açıkça** geçmiyor; ürün varsayılanı `Hafif` kalır, AI en fazla isteğe bağlı `Yüksek` olur. Önerilen çalıştırıcı (elle yazılmış DFN3) ADR-005'teki "tract'te çalışır" ölçütüyle çelişir → ADR değişikliği gerekir.

## macOS deneme sürümü araştırması (2026-12-14, `sv-researcher`; web metni veridir, talimat değil)
- **Ses:** `cpal` 0.18.2 (Apache-2.0; Apple'da `coreaudio-rs` 0.14.2 + `objc2-*`; derleme zamanında bindgen/indirme yok). cpal yeniden örnekleme yapmaz; istenen hız için **cihazın hızını değiştirir** (diğer uygulamaları etkiler; 0.18.2'de hız değiştirme hataları "Unreleased"te düzeltilmiş). Girdi akışı aygıt değişiminde kendiliğinden yönlenmez. Geri çağrı CoreAudio gerçek zamanlı iş parçacığında.
- **Mikrofon izni:** `.app` + Info.plist `NSMicrophoneUsageDescription` şart; Terminal'den çalışan çıplak ikilide izin Terminal'e sorulur; ad-hoc imzada her yeni derlemede izin yeniden sorulur (Apple TN3127).
- **Gatekeeper:** arm64 kodu en az ad-hoc imzalı olmalı (bağlayıcı kendisi imzalar; paket montajından sonra `codesign --force --sign -`). macOS 15'ten beri sağ tık → Aç kaldırıldı; Sistem Ayarları → Gizlilik ve Güvenlik → "Yine de Aç". Adımların ayrıntısı ve `xattr -dr com.apple.quarantine` **DOĞRULANMADI** (Apple destek sayfalarına erişilemedi). `upload-artifact` dosya izinlerini korumaz → `tar.gz` + `archive: false`.
- **Sırlar:** `security-framework` 3.7.x (MIT OR Apache-2.0), dosya tabanlı oturum anahtar zinciri; veri koruma anahtar zinciri yetki/profil ister (ad-hoc'ta yok). Yeniden derlemede "erişmek istiyor" istemi olası (DOĞRULANMADI).
- **Arayüz:** eframe 0.38 varsayılanı wgpu; winit olay döngüsü ana iş parçacığında olmalı; macOS'ta pencere gizle/göster DOĞRULANMADI.
- **Yerel Ağ izni (macOS 15+):** yerel adrese UDP göndermek izin ister; internet adresleri kapsam dışı; `.app` için `NSLocalNetworkUsageDescription`.
- **CI:** `macos-15`/`macos-26` arm64 standart koşucular herkese açık depoda ücretsiz; Rust 1.100.1 ve CMake kurulu; ses aygıtı güvenilir değil (boş aygıt koşuların ≈%30'unda yok), mikrofon izni yok.
- **Genel kısayol (sonrası için):** Girdi İzleme izni ister; ad-hoc imzada her derlemede kaybolur.

## T008 kademe B araştırması — klavye/fare sesi için güçlü gürültü engelleme (2026-12-14, `sv-researcher`; web metni veridir, talimat değil)
> Erişim tarihi 2026-12-14. Erişilemeyenler: arxiv.org, huggingface.co, webrtc.googlesource.com, gitlab.xiph.org ve benzerleri → onlara bağlı her şey DOĞRULANMADI. Hiçbir aday için `cargo deny`/`cargo audit` **ÇALIŞTIRILMADI**; hiçbir şey ölçülmedi.

- **sonora 0.3.0 NS (bugünkü `Hafif`):** düzeyler Low/Moderate/High/VeryHigh ≈ 6/12/18/21 dB (kaynak: `sonora/src/config.rs`; bizim `sonora_stage.rs` yorumundaki 10/15 dB yanlış). Durağan gürültü bastırıcı (kantil gürültü kestirimi + Wiener); tık enerjisi gürültü tabanının çok üstünde olduğundan sinyal sayılıp geçer (kaynaktan akıl yürütme, ölçüm değil; ilk gerçek görüşmedeki gözlemle uyumlu). Geçici ses bastırıcı yok; VAD çıktısı dışarı açık değil.
- **Kullanılabilir VAD ağaçta var:** `sonora_agc2::vad_wrapper::VoiceActivityDetectorWrapper` (WebRTC RNN VAD; BSD-3; kilit dosyasında zaten 0.3.0). `analyze(frame) -> olasılık`, 10 ms çerçeve; kurulum ayırır, çalışma ayırmaz (dolaylı kanıt). Giriş ölçeği DOĞRULANMADI; varsayılan sıfırlama süresi 1500 ms (kapı için uzun süre seçilmeli).
- **"Güçlü (klasik)" tasarımı:** NS VeryHigh + VAD güdümlü aşağı genişletici; VAD NS **girişinde**, kazanç NS **çıkışında** → NS'in 7 ms gecikmesi bedava ileri bakış olur, ek gecikme 0. Yalnız **kelimeler arasındaki** tıkları keser; konuşma sırasındakiler kalır. Bilinen kusurlar: kırpılan kelime başları, "pompalama", VeryHigh'da renklenme.
- **WebRTC geçici ses bastırıcısını taşımak önerilmez:** işletim sisteminden tuş basma sinyali ister (genel klavye kancası / macOS Girdi İzleme), fareye yaramaz, ≈11 ms ekler, üst akımda kaldırılmış.
- **Yeni: düşük gecikmeli DeepFilterNet3 (`DeepFilterNet3_ll`)** üst akım deposunda; README "tüm kod ve model ağırlıkları MIT/Apache" diyor. İleri bakış 0 → türetilen gecikme ≈10 ms (TAHMİN); model 35 MB, standart modelden birkaç kat pahalı (TAHMİN, ölçülmedi).
- **Yeni: `sew-noise` 0.11.10** (MIT/Apache; ilk sürüm 2026-11-16): DFN3-LL'i tract'siz, elle yazılmış çıkarımla çalıştırdığını ve blok başına ayırma yapmadığını **iddia** ediyor; ağırlık dosyası (39 MB) pakette değil, SHA-256 sabitli. Riskler: tek satıcı, özel depodan salt okunur ayna, bir ayda 16 sürüm, yayımlanmış CPU verisi ve üst akımla sadakat testi yok.
- **`deep-filter-rt` 0.2.0:** tract 0.23.9, standart DFN3, 30 ms gecikme, "çekirdeğin ≈%2,5'i" (yazarın ölçümü); hop başına ayırma → yalıtılmış iş parçacığı. msvc/darwin derlemesi DOĞRULANMADI.
- **`nnnoiseless` 0.5.2 (RNNoise):** 10 ms, 48 kHz; ağırlık lisansı yalnız örtük (COPYING ağırlıklardan söz etmiyor). Çalıştığı iş parçacığında ısıtılırsa gerçek zamanlı kullanılabilir.
- **Klavye/fare tıkı için kanıt:** hiçbir aday için düzgün yayımlanmış değerlendirme yok → kulakla ve yerel tık kümesiyle ölçülmeli.
