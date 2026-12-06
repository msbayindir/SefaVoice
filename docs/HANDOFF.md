# SefaVoice — handoff (yeni oturumun giriş noktası)

Son güncelleme: 2026-12-06

## Şu an neredeyiz
- **Planlama bitti.** Mimari, 10 ADR, 15 görev paketi, test/performans/güvenlik planı yazıldı. Üç araştırma ajanı, bağımsız mimari ve güvenlik denetimi, iki yeniden denetim turu çalıştı ([REVIEW.md](REVIEW.md)).
- **Kod yok.** Depo yalnızca belge içeriyor. Cargo workspace henüz oluşturulmadı.
- **Kodlama onayı verilmedi.** Kullanıcı açıkça onaylamadan hiçbir görev başlatılmaz.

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
| Bağlantı | LAN (mDNS/manuel), doğrudan host, eşzamanlı arama ile hole punch, isteğe bağlı STUN; çift CGNAT garanti değil | [002](adr/ADR-002-baglanti-ve-davet.md) |
| Ses G/Ç | `wasapi` crate, event-driven shared mode; fallback cpal | [003](adr/ADR-003-windows-ses.md) |
| Codec | libopus 1.6 (`opus` + `opusic-sys`), 48 kHz mono 20 ms; Kalite / Dayanıklı profilleri | [004](adr/ADR-004-codec.md) |
| DSP/AI | `sonora` klasik zincir; AI modeli T008 bake-off'unda; varsayılan `Hafif`; çıkarım `tract` | [005](adr/ADR-005-dsp-ve-ai.md) |
| Jitter/saat | RX render talebiyle sürülür; tek resampler; kendi jitter buffer'ımız | [006](adr/ADR-006-jitter-ve-saat.md) |
| GUI/girdi | eframe + glow; Raw Input ile PTT; tray | [007](adr/ADR-007-gui-ve-girdi.md) |
| Güvenlik | Ed25519 kimlik, sabitleme, tek kullanımlık davet, zorunlu SAS onayı, DPAPI | [008](adr/ADR-008-guvenlik-ve-kimlik.md) |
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

## Güncel devir — 2026-12-07 (bu bölüm üsttekilerle çelişirse bu geçerlidir)

**Nerede kaldık:** T000 ACCEPTED (kısmi). **T001 IN_PROGRESS, yarıda devredildi:** dal `t001/workspace`'te tek commit var (workspace iskeleti, `sv-core`, `ci.yml`, `deny.toml`); ilk CI koşusu **KALDI**. Geliştirici ajan oturum buluta taşınırken durduruldu; rapor vermedi, bağımsız inceleme yapılmadı.

**T001 ilk koşusunda kalan adımlar (CI logundan, Fable okudu):**
1. `cargo clippy -D warnings`: `sv-core` testinde `map()` + `count()` (clippy `suspicious_map`) → derleme hatası.
2. `cargo deny check` advisories: `paste` (bakımsız), `anymap2` (bakımsız), **`tract-nnef` güvenlik açığı** (NNEF tensör ayrıştırıcısında tamsayı taşması → model yüklemede sınır dışı okuma). bans/licenses/sources temiz.
3. `cargo audit`: 1 güvenlik açığı (aynı tract kaydı).
4. "Negatif örnek — bilinmeyen git kaynağı reddedilmeli" adımı kaldı (neden okunmadı).
5. Uyarılar: kullanılmayan workspace bağımlılığı `windows-sys`; `workspace.package.repository` alanı.

**Fable kararı gereken yeni bulgu:** DFN3 için sabitlenen tract `=0.21.4` zincirinde bilinen bir güvenlik açığı var. Seçenekler: (a) `deep_filter`/tract'i T001 workspace'inden tamamen çıkarıp T008'e bırakmak (**önerilen**: AI kipi zaten isteğe bağlı ve bake-off'a bağlı; `Cargo.lock`'ta açık taşımayız), (b) gerekçeli `deny.toml` istisnası (model dosyası ikiliye gömülü ve SHA-256 sabit olduğundan saldırı yüzeyi dar — ama istisna kalıcılaşır). ADR-005 Ek A'ya işlenmeli. Bakımsız `paste`/`anymap2` hangi bağımlılıktan geliyor, `cargo tree -i` ile bakılmalı.

**Depo ve ortam:**
- Herkese açık depo: `msbayindir/SefaVoice` (MIT). Geçmiş, yazar e-postası GitHub noreply adresiyle değiştirilerek **yeniden yazıldı**; 2026-12-07 öncesi belgelerde geçen commit SHA'ları ve Actions koşu numaraları (`1f77c72`, `958a198`, `4770…` vb.) **özel arşiv deposuna** (`msbayindir/SefaVoice-private-archive`) aittir, açık depoda çözülmez. T000 CI kanıtı (loglar/artifact'lar) orada ve spike `RESULT.md` dosyalarındadır.
- Depo açık olduğundan Actions dakikaları sınırsızdır; koşu sınırı kalktı, yine de israf edilmez.
- PC-A'da Smart App Control yerel Rust ikililerini engeller (ADR-009 Ek A). Bulut (Linux) ortamında SAC yoktur: Windows'a özgü olmayan crate'ler (`sv-core`, `sv-jitter`, `sv-dsp-core`, kısmen `sv-codec`/`sv-net`) orada doğrudan `cargo test` ile denenebilir; **kabul kapıları yine `windows-latest` CI'dır** (hedef `x86_64-pc-windows-msvc`).
- Commit kimliği GitHub noreply adresi olmalı; kişisel e-posta, gerçek ad, yerel kullanıcı yolu depoya/loglara yazılmaz.

**Kullanıcı kararları (kalıcı):** T000–T014 için toplu kodlama onayı (aşamalar arası sorulmaz); SAC kararı gerçek cihaz testlerine ertelendi; depo herkese açık + MIT; kullanıcıyla sade, teknik olmayan Türkçe konuşulur. Durulacak yerler: SAC, iki-PC/kardeş testleri, modem/firewall/UPnP, yeni dış servis, ücret.

**Sıradaki iş:** T001'i bitir (yukarıdaki 1–5 + tract kararı) → bağımsız `sv-reviewer` → triage → kabul → T002 ∥ T003 ∥ T004. Fable kod yazmaz; düzeltmeler `sv-implementer`'a atanır.
