# T013 — Güvenlik sertleştirme, performans ölçümü ve paketleme

**Durum:** PLANNED

## Amaç
Tüm güvenlik testlerini son kez tam koşmak, oyun üzerindeki etkiyi ölçmek ve temiz bir Windows'ta çalışan taşınabilir dağıtım klasörünü üretmek.

## Kapsam dışı
Yeni özellik. Kod imzalama satın alımı. Yükleyici (installer).

## Önkoşullar
T012 kabul edilmiş. Ölçüm için en az bir oyun ve PresentMon.

## Bağımlı görevler
T012. T014 bunu bekler.

## Yetkili dosyalar/modüller
`packaging/**`, `about.toml`, `licenses/**`, `sv-app` derleme betiği ve manifest/simge kaynakları. Başka yerde **yalnızca** bu görevde bulunan bulguların düzeltmesi, entegratör sırasıyla.

## İlgili ADR
[009](../adr/ADR-009-paketleme.md), [008](../adr/ADR-008-guvenlik-ve-kimlik.md), [010](../adr/ADR-010-log-ve-hata.md); [SECURITY](../SECURITY.md); [PERFORMANCE](../PERFORMANCE.md)

## Beklenen davranış ve arayüz sözleşmesi
- **Dağıtım klasörü:** `SefaVoice.exe`, `models/` (özetleri ikilide), `licenses/` (`cargo-about` çıktısı + model lisansları + libopus/sonora vb.), `BENİOKU.txt` (SmartScreen "Ek bilgi → Yine de çalıştır", Smart App Control kontrolü, güvenlik duvarı istemi, SHA-256 doğrulama).
- Statik CRT; manifest (PerMonitorV2 DPI, `asInvoker`); simge.
- **DLL arama sertleştirmesi:** `/DEPENDENTLOADFLAG:0x800` + `main` başında `SetDefaultDllDirectories`.
- Sürüm SHA-256 dosyası.
- Panik kancası ve log döndürmenin son hali; minidump yazılmaz.
- **Performans ölçümü:** [PERFORMANCE §6](../PERFORMANCE.md) yöntemi — K / S / T koşulları, A/A gürültü tabanı, ≥5 koşu; CPU-sınırlı ve GPU-sınırlı birer oyun (mümkünse); Wi-Fi ve Ethernet; upload yükü altında.

## Devir ekleri (2026-12-07, bağlayıcı — T001–T006 incelemelerinden)
- Pano sıfırlama (T006-D4): `write_volatile` + `compiler_fence`, hata yolunda da.
- Kararsız test taraması (T006-D5): `pipeline_threads::realtime_fake_devices_two_pipelines` yük altında.
- T001-D12 (`--remap-path-prefix`), T001-Y2 / T003-GK (önbelleksiz CI derlemesi), T004-FZ (hedef başına ≥1 saat fuzz).
- Linux ön kapısı `sv-app`'i derlemediği için Windows'a özgü uyarılar yalnız CI'da çıkar (T006 2. tur YÜKSEK-1): `sv-app` değişikliklerinde Windows CI sonucu görülmeden "geçti" denmez.

## Güvenlik / gerçek zamanlı sınırlar
Dağıtıma lisansı belirsiz hiçbir dosya girmez. Paketleme betiği ağdan bir şey indirmez. Sürüm derlemesi `--locked`.

## Testler ve ölçüm yöntemi
- [TEST_PLAN §7](../TEST_PLAN.md) güvenlik testlerinin **tamamı**, son derleme üzerinde.
- Log kanarya taraması: sahte sır/anahtar/davet/IP enjekte edilip tüm log düzeylerinde ve panik çıktısında aranır.
- `dumpbin /dependents`: VC çalışma zamanı DLL'i yok.
- Process Monitor: EXE klasöründen DLL yüklenmiyor (klasöre sahte `opengl32.dll` vb. konarak).
- Temiz Windows 10 22H2 ve Windows 11 (Smart App Control açık ve kapalı) sanal makine/PC'de standart kullanıcıyla ilk çalıştırma; SmartScreen ve güvenlik duvarı davranışı kaydı.
- `cargo audit`, `cargo deny check`, `cargo about generate`.
- 60 dk oyun yükünde underrun/overrun ve deadline miss.

## Kabul kriterleri
- [ ] Güvenlik testlerinin tümü geçer; geçmeyen/çalıştırılamayan açıkça listeli.
- [ ] Log kanarya taraması temiz.
- [ ] Oyun etkisi: ping ve FPS medyan farkı ≤ A/A gürültü tabanı — ya da aşıldıysa sayılarla raporlandı ve blocker olarak işaretlendi.
- [ ] 60 dk oyun yükünde underrun/overrun 0.
- [ ] Taşınabilir klasör temiz Windows'ta başka bir şey kurmadan çalışıyor; Smart App Control sonucu kayıtlı.
- [ ] DLL ele geçirme denemesi başarısız (Process Monitor kanıtı).
- [ ] `licenses/` eksiksiz; `cargo deny`/`audit` temiz.
- [ ] Tüm ölçümler PERFORMANCE.md'ye girecek biçimde, §1 kayıt kuralıyla teslim edildi.

## Reviewer checklist
- Ölçümlerde koşu sayısı, sıra karıştırma ve gürültü tabanı var mı; tek koşudan sonuç çıkarılmış mı?
- Dağıtımdaki her ikili/model için lisans var mı?
- Sertleştirme bayrakları son ikilide gerçekten etkin mi (bağlayıcı çıktısı)?
- Smart App Control engeli "çalışıyor" diye geçiştirilmiş mi?

## Geri alma yöntemi
[README](README.md). Dağıtım klasörü yeniden üretilebilir; önceki sürümün klasörü saklanır.

## Rapor formatı
[README](README.md) + güvenlik testi tablosu + oyun etkisi tablosu.
