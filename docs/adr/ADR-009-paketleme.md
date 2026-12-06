# ADR-009 Paketleme

- **Durum:** Kabul edildi (plan aşaması). Uygulamayla **doğrulanmadı**; aşağıdaki doğrulama adımları sonucu değiştirebilir.
- **Tarih:** 2026-12-06
- **Karar veren:** Fable (baş mimar); bağımsız denetim kaydı: [../REVIEW.md](../REVIEW.md)
- **İlgili görevler:** T013, T014

## Bağlam
Ürün gereksinimleri ve araştırma kanıtı: [../PLAN.md](../PLAN.md) §0 ve [../RESEARCH.md](../RESEARCH.md).

## Karar, gerekçe, alternatifler ve fallback
Taşınabilir klasör (`SefaVoice.exe` + `models/` + `licenses/`), `+crt-static`, imzasız, `cargo-about`. **DLL arama sırası sertleştirmesi:** `/DEPENDENTLOADFLAG:0x800` + `main` başında `SetDefaultDllDirectories(SYSTEM32)`; Process Monitor ile EXE klasöründen DLL yüklenmediği test edilir. Sürüm SHA-256'ları ikinci kanaldan doğrulanır. **Risk:** Win11 Smart App Control imzasız EXE'yi engelleyebilir; Artifact Signing ABD/Kanada dışı bireylere kapalı.

## Doğrulama
T013: dumpbin ile VC çalışma zamanı bağımlılığı olmadığı; Process Monitor ile EXE klasöründen DLL yüklenmediği; temiz Win10 ve Smart App Control açık Win11'de deneme; cargo-about lisans çıktısı.

## Değişiklik kaydı
- 2026-12-06: İlk sürüm (plan revizyon 4).
