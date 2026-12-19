# T018 — macOS bas-konuş ve kısayol tuşları (deneme sürümü)

**Durum:** PLANNED (2026-12-19). T017 ek turu kabul edilince başlar (aynı dosyalar: `sv-app/src/{app.rs, ui.rs, platform.rs, vm/*}`).

## Amaç
Mac deneme sürümünde bugün bas-konuş ve kısayol tuşları yok ([ADR-011](../adr/ADR-011-macos-deneme-surumu.md) "gelmeyenler"). Kullanıcı kararı (2026-12-14, yol haritası): Mac'e bas-konuş eklensin. Bu görev, başka bir uygulama/oyun öndeyken de çalışan bas-konuş, sustur ve sağırlaştır tuşlarını Mac'e getirir.

İlgili: [ADR-007](../adr/ADR-007-gui-ve-girdi.md), [ADR-011](../adr/ADR-011-macos-deneme-surumu.md) (bu görevle "gelmeyenler" listesinden çıkar — ek yazıldı), [SECURITY](../SECURITY.md).

## Karar (entegratör, 2026-12-19; araştırma: yalnız depo + kilitli crate kaynakları, ağ isteği yok)
- **Yöntem:** yalnız dinleyen `CGEventTap` (`kCGEventTapOptionListenOnly`), `objc2-core-graphics` 0.3.2 + `objc2-core-foundation` 0.3.2 üzerinden. İkisi de `Cargo.lock`'ta zaten var; **yeni paket yok**, yalnız özellik bayrakları ve `sv-platform`'a iki bağımlılık kenarı (ön onaylı): `objc2-core-graphics` `default-features = false`, `["std", "CGEvent", "CGEventTypes", "CGEventSource", "CGRemoteOperation"]`; `objc2-core-foundation` `["std", "CFRunLoop", "CFMachPort", "CFDate"]`. Varsayılan özellikler açılmaz.
- Neden bu: tuşu tüketmez (oyun tuşu görmeye devam eder), tuş bırakmayı ve fare yan tuşlarını verir, kendi iş parçacığında çalışır, en dar izni ister (Girdi İzleme). Reddedilenler: `NSEvent` genel izleyici (daha güçlü "Erişilebilirlik" izni, ana iş parçacığı), IOHID ve Carbon (yeni paket; Carbon tuşu tüketir).
- **Mimari:** Windows'takiyle aynı zincir yeniden kullanılır: `KeyFilter` → `InputGuard` → `EventHub`/posta kutusu → arayüz iş parçacığı → oturum → sınırlı SPSC komutu → TX. Ses yolunda değişiklik yok. Yeni normal öncelikli `sv-hotkey-tap` iş parçacığı kendi `CFRunLoop`'unu kısa aralıklarla (`run_in_mode`, ≤250 ms) döndürür; durdurma/yeniden bağlama atomik bayraklarla (`CFRunLoop` `!Send` olduğundan başka iş parçacığına taşınmaz, bunun için `unsafe` yazılmaz).
- Kayıtlı tuş biçimi değişmez (`sv-core` dokunulmaz): Windows VK kodu saklanır, Mac tuş koduna saf bir tabloyla çevrilir. Mac'te olmayan/kilitlenen tuşlar (Caps Lock, Insert, Num/Scroll Lock) reddedilir ve nedenini söyleyen metin gösterilir.

## Gizlilik ve güvenlik (inceleme reddi nedeni)
Dinleyen bir tap, sistemdeki **bütün** tuş basışlarını görür. Kod şunları garanti eder ve testle/okumayla gösterir:
- Hiçbir tuş atanmamışsa ve bas-konuş kapalıysa tap **hiç kurulmaz**; izin de istenmez. İzin yalnız kullanıcı bas-konuşu açınca ya da tuş atayınca istenir.
- Maske yalnız gereken olay sınıflarını içerir (klavye ataması yoksa klavye olayları dinlenmez; fare ataması yoksa fare olayları dinlenmez).
- Geri çağrı yalnız tuş kodunu, yineleme bayrağını, değiştirici bayraklarını ve düğme numarasını okur; hemen atanmış kodlarla karşılaştırır; başka hiçbir şeyi saklamaz. `keyboard_get_unicode_string` gibi karakter okuyan çağrı **kullanılmaz**.
- Geri çağrıda log, bellek ayırma, kilit yok. `Debug` çıktılarında tuş kodu yok.
- Tap sistemce kapatılırsa (`TapDisabledBy*`) yeniden açılır ve o anda basılı sayılan her şey bırakılır (kapalıya düş). Bekçi (`CGEventSource::key_state`) tuş bırakma kaçarsa bas-konuşu ~500 ms içinde bırakır.
- Süreç yükseltilmez; izin verilmezse uygulama bugünkü gibi çalışır (açık mikrofon + düğmeler) ve ne yapılacağını söyler.
- `SECURITY.md`'ye iki platformu kapsayan "genel tuş gözlemi" satırı eklenir (entegratör).

## Arayüz
- Ayarlar → Kısayollar Mac'te de etkin olur (bugünkü tek satırlık "yok" notu kalkar).
- İzin durumu sade dille: "İzin gerekli" → düğme sistem iznini ister; verilince "uygulamayı kapatıp aç" yönlendirmesi (yeniden başlatma gerekip gerekmediği DOĞRULANMADI — metin ikisini de kapsar); reddedilmişse Sistem Ayarları → Gizlilik ve Güvenlik → Girdi İzleme yolu anlatılır. Her yeni derlemede iznin yeniden verilmesi gerekebileceği söylenir (imzasız sürüm; DOĞRULANMADI).
- Bütün metinler iki dilde (`vm/i18n.rs`), Türkçesi "sen" hitabıyla.

## Yetkili dosyalar
`crates/sv-platform/src/mac_tap.rs` (yeni; saf kısımları her işletim sisteminde derlenir ve test edilir), `crates/sv-platform/src/lib.rs` (modül satırı), `crates/sv-platform/Cargo.toml` ve kök `Cargo.toml` (yalnız yukarıdaki iki girdi), `Cargo.lock` (yalnız iki kenar; yeni paket çıkarsa dur ve raporla), `crates/sv-app/src/{platform.rs, main.rs (platform başlatma), app.rs, ui.rs, vm/caps.rs, vm/hotkey.rs, vm/i18n.rs, vm/settings.rs, vm/warnings.rs, vm/diag.rs}`, `packaging/macos/{BENIOKU.txt, README.txt}`. `sv-core`, `sv-engine`, ses kasaları ve Windows kodunun davranışı değişmez (ortak kodu paylaşmak için taşınan parçalar raporlanır).

## Kabul kriterleri
- Saf mantık her işletim sisteminde birim testli: VK→Mac tuş kodu tablosu (kabul edilen her tuş ya eşlenir ya açıkça reddedilir), değiştirici tuş çözücü (sol/sağ, son bırakılan bırakır), fare düğmesi eşlemesi, maske kurucu (atama yok → tap yok; yalnız fare → klavye biti yok), yineleme kenar üretmez, `Debug` tuş kodu içermez, izin durumu görünümü (izin sonucu dışarıdan verilerek).
- macOS CI: `clippy -D warnings`, testler, paket; `cargo tree`'de yeni paket yok; `cargo deny` geçer.
- Windows davranışı değişmedi (mevcut testler + Windows CI).
- Mutasyon örnekleri; gizlilik garantileri için kod okuma kanıtı.

## Elle test (kullanıcı, M1 — T018-GC; otomatik doğrulanamaz)
İlk izin istemi ve "izin ver, kapat-aç" akışı; yeni sürüm kurunca iznin durumu; tuşla, değiştirici tuşla (ör. sağ Option) ve fare yan tuşuyla bas-konuş — başka uygulama ve tam ekran oyun öndeyken; oyun tuşu hâlâ görüyor mu; ekran kilidi/kullanıcı değişiminde bırakıyor mu; pencere arkadayken gecikme hissediliyor mu (App Nap — DOĞRULANMADI; gerekirse ayrı düzeltme). **İnceleme 1 ekleri:** başka uygulamada parola alanı açıkken bas-konuş; uygulama açıkken izni Sistem Ayarları'ndan geri alma (işlemci kullanımı ve uyarı); genel Shift/Control/Option atamasında "bir yanı bırak, sonra ötekini" sırası; Command, Caps Lock ve Insert atanmak istenince doğru ret metni.

## Ek tur (2026-12-19, inceleme 1 sonrası)
T018-O1 ve T018-D1…D8 ([REVIEW](../REVIEW.md)). Yetkili dosyalar yukarıdakilerle aynı; ek olarak `packaging/macos/build-app.sh` içinde **yalnız** mikrofon izni metni ("sesinizi" → "sesini") — entegratör onayı.

## DOĞRULANMADI (araştırmada yerelde doğrulanamayanlar)
Hangi yöntemin hangi macOS iznini istediği; izin isteminin tam davranışı ve yeniden başlatma gereği; imzasız derleme değişince iznin durumu; parola alanlarında (Secure Event Input) ve tam ekran oyunlarda olay teslimi; Mac tuş kodu değerleri ve fare düğme numaraları (tablo gerçek cihazda sınanacak); `key_state` okumasının izin isteyip istemediği; arka planda arayüz iş parçacığının yavaşlatılması.

## Rapor formatı
[README](README.md).
