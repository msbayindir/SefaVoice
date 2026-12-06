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
- 2026-12-07: Smart App Control gözlemi işlendi (aşağıdaki ek).

## Ek A — Smart App Control gözlemi (2026-12-06/07)
PC-A'da Smart App Control zorlama kipinde (`VerifiedAndReputablePolicyState = 1`; CodeIntegrity olayları 3077/3118). Yerelde derlenen imzasız ikililer `os error 4551` ile engellendi (cargo build script'leri, test ve spike ikilileri). "SAC imzasız EXE'yi engelleyebilir" artık varsayım değil, **PC-A'da gözlemdir**; CI'da derlenen imzasız `SefaVoice.exe` için de engellenme **beklenir (DENENMEDİ)**.

- Geliştirme etkisi: derleme ve test GitHub Actions'ta (gizli depo) yapılır; PC-A'da gerçek cihaz ölçümleri SAC kararına kadar yapılamaz.
- Ürün etkisi: SAC açık bir PC'de uygulama çalışmaz. Seçenekler: (1) kullanıcı SAC'yi kapatır (kullanıcı kararı; yeni derlemelerde yeniden açılabildiği bildiriliyor, bu makinede DOĞRULANMADI); (2) güvenilir kod imzalama (ücretli; Artifact Signing Türkiye'deki bireylere kapalı); (3) kabul edilmiş kısıt.
- **Karar kullanıcıda ve ertelendi** (2026-12-07: gerçek cihaz testlerine kadar). PC-B'nin SAC durumu **bilinmiyor**; T006'dan önce kontrol edilir.
