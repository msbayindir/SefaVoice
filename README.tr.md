<p align="center">
  <img src="docs/assets/logo.svg" width="112" alt="SefaVoice logo">
</p>

<h1 align="center">SefaVoice</h1>

<p align="center"><b>İki kişi için özel, düşük gecikmeli sesli görüşme. Ses sunucusu yok. Hesap yok.</b></p>

<p align="center">
  <a href="../../actions/workflows/ci.yml"><img src="https://github.com/msbayindir/SefaVoice/actions/workflows/ci.yml/badge.svg?branch=main" alt="CI"></a>
  <img src="https://img.shields.io/badge/platform-Windows%2010%2F11%20x64-0078D6" alt="Windows 10/11 x64">
  <img src="https://img.shields.io/badge/macOS-Apple%20Silicon%20deneme-lightgrey?logo=apple" alt="macOS Apple Silicon deneme">
  <img src="https://img.shields.io/badge/Rust-stable-orange?logo=rust" alt="Rust">
  <img src="https://img.shields.io/badge/license-MIT-green" alt="MIT">
  <img src="https://img.shields.io/badge/status-pre--release-yellow" alt="pre-release">
</p>

<p align="center"><a href="README.md">English</a> · <b>Türkçe</b></p>

<p align="center">
  <img src="docs/assets/how-it-works.svg" width="720" alt="İki bilgisayar doğrudan ve şifreli bağlı; arada sunucu yok">
</p>

İki kişi için Windows'ta çalışan, şifreli, düşük gecikmeli, doğrudan (P2P) sesli görüşme uygulaması; Rust ile yazılıyor. Ses iki bilgisayar arasında gider, hiçbir sunucudan geçmez. Oyun oynarken konuşmak için tasarlandı; hedefler sırasıyla: doğal ses, oyunun ping ve FPS'ine az etki, düşük gecikme. **Bunlar tasarım hedefidir; gecikme, işlemci/bellek kullanımı ve oyuna etki henüz gerçek cihazda ölçülmedi.**

Hesap yok. Telemetri yok. Ses kaydı yok. Uygulama varsayılan olarak hiçbir dış sunucuya istek atmaz. Ayrı evler arasında bağlanmak için çoğunlukla isteğe bağlı "dış adresimi bul" seçeneğini açman gerekir (herkese açık bir sunucuya tek bir STUN sorgusu; aşağıda *Gizlilik sınırları*).

> **Durum: erken geliştirme (ön sürüm).** Çekirdek, otomatik testlerde ve tek bir gerçek bilgisayarda yerel döngüde çalışıyor. İlk gerçek görüşme 2026-12-14'te yapıldı: iki ayrı evdeki bir Apple Silicon Mac ile bir Windows bilgisayar doğrudan bağlandı (NAT delme, modem ayarına dokunmadan) ve iki kullanıcının bildirdiğine göre yaklaşık 10 dakika sorunsuz konuşuldu. O görüşmede hiçbir şey ölçülmedi ve bu yalnızca tek bir ağ çifti. Günlük kullanıma hazır değil. Güncel durum: [docs/STATUS.md](docs/STATUS.md).

## 👀 Açınca ne göreceksin?

Üyelik ekranı, sunucu listesi, arkadaş listesi yok. İki sekmeli küçük bir pencere: **Görüşme** ve **Ayarlar**. Türkçe ya da İngilizce.

1. **İlk açılış: bir kez eşleş.** Görüşme sekmesi tek bir şey sorar: *"Davet edeceğim"* mi, *"Bana davet geldi"* mi? Sonra aynı evde mi ayrı evlerde mi olduğunuzu sorar ve adımları ekran ekran gösterir. Birbirinize herhangi bir mesajlaşma uygulamasından bir kod gönderirsiniz; karşı tarafa güvenilmeden önce ikiniz de ekrandaki dört kelimeyi karşılaştırırsınız. İkiniz de kelimeleri onaylayana kadar mikrofonun kapalı kalır; kelimeleri sesli okumak için penceredeki *"Basılı tut, konuş"* düğmesini basılı tutarsın. Bunu yalnız bir kez yaparsınız.
2. **Sonraki her gün: tek düğme.** **Ara**'ya bas. Karşı tarafta *"Hazır bekle"* açıksa onun uygulaması bip sesiyle çalar, o kabul eder; yeniden kod alıp vermek gerekmez. Arama kabul edilmeden ses başlamaz.
3. **Görüşme sırasında.** Süreyi gösteren bir durum satırı, tek kelimelik bağlantı kalitesi (*İyi / Orta / Zayıf*), mikrofon seviyen ve iki düğme: mikrofonu kapat, sesi kapat.
4. **Ayarlar.** Mikrofon ve kulaklık seçimi, karşı taraf olmadan çalışan mikrofon testi, gürültü azaltma (hafif, güçlü ya da isteğe bağlı yapay zekâ kipi), bas-konuş ve kısayol tuşları, dil. Adresler, istatistikler ve tanılama *Gelişmiş* başlığı altında katlı durur; çoğu kişinin açması gerekmez.

<table>
  <tr>
    <td align="center"><img src="docs/assets/screenshots/tr-01-call.png" width="330" alt="İlk açılış: bir kez eşleş"><br><sub>İlk açılış: bir kez eşleş</sub></td>
    <td align="center"><img src="docs/assets/screenshots/tr-02-wizard-place.png" width="330" alt="Sihirbaz her seferinde tek şey sorar"><br><sub>Sihirbaz her seferinde tek şey sorar</sub></td>
  </tr>
  <tr>
    <td align="center"><img src="docs/assets/screenshots/tr-03-settings.png" width="330" alt="Ayarlar: cihazlar ve gürültü azaltma"><br><sub>Ayarlar: cihazlar ve gürültü azaltma</sub></td>
    <td align="center"><img src="docs/assets/screenshots/tr-04-settings-keys.png" width="330" alt="Ayarlar: mikrofon testi, bas-konuş, kısayollar"><br><sub>Ayarlar: mikrofon testi, bas-konuş, kısayollar</sub></td>
  </tr>
  <tr>
    <td align="center"><img src="docs/assets/screenshots/dark-01-call.png" width="330" alt="Koyu görünüm"><br><sub>Koyu görünüm: sistemin temasını izler</sub></td>
    <td align="center"><img src="docs/assets/screenshots/dark-03-settings.png" width="330" alt="Koyu görünümde Ayarlar"><br><sub>Koyu görünümde Ayarlar</sub></td>
  </tr>
</table>

<sub>Windows sürümünün gerçek ekran görüntüleri; bir CI makinesinde otomatik alındı (<a href=".github/workflows/screenshots.yml">iş akışı</a>), çizim ya da düzeltme yok. Görüşme sırasındaki ekran henüz yok, çünkü gerçek bir arama gerekiyor.</sub>

## 🎯 Neden?

Yaygın sesli sohbet uygulamaları sesi bir şirketin sunucusundan geçirir, hesap ister ve arka planda bir tarayıcı motoru çalıştırır. SefaVoice'un hedefi tersi:

- **Doğrudan bağlantı.** Ses iki bilgisayar arasında gider; arada ses sunucusu yoktur.
- **Uçtan uca şifreli.** QUIC / TLS 1.3 üzerinde, karşı tarafın anahtarı sabitlenerek. Kendi kriptografimizi yazmıyoruz (quinn + rustls + ring).
- **Doğrulanmış eşleşme.** Kopyala-yapıştır davet kodu; ardından iki taraf dört kelimeyi karşılaştırır, sonra karşı tarafa güvenilir.
- **Hafif olacak şekilde tasarlandı.** Saf Rust; Electron, tarayıcı motoru ya da ek çalışma zamanı yok. Arayüz gizliyken çizim yapmaz. (İşlemci ve bellek kullanımı henüz ölçülmedi.)
- **Taşınabilir.** Kurulum gerektirmeyen tek klasör.

## ✅ Bugün çalışanlar

Aşağıdaki her madde yazıldı, bağımsız incelemeden geçti ve Windows CI'da yeşil. Aksi belirtilmedikçe "çalışıyor" *otomatik testlerde* demektir.

| Alan | Durum |
|---|---|
| Ses giriş/çıkış | WASAPI yakalama ve çalma, 48 kHz, MMCSS'e kayıtlı ses thread'leri |
| Codec ve tampon | Opus 48 kHz / 20 ms, jitter buffer, paket kaybı gizleme |
| İletim | TLS 1.3 üzerinde QUIC datagramları, sabitlenmiş eş anahtarı, sınırlı kilitsiz kuyruklar |
| Eşleşme | Tek kullanımlık davet kodu, iki tarafta dört kelimeyle doğrulama, şifreli yerel anahtar deposu (DPAPI) |
| Yeniden arama | Eşleşmiş kişiyi yeni kod olmadan arama; son bilinen adresler şifreli saklanır |
| NAT'tan geçme | İki yönlü davet/yanıt kodu ve eşzamanlı arama (UDP delik açma); 60 saniyeye kadar kendiliğinden yeniden bağlanma |
| Kolay arama | İsteğe bağlı "Hazır bekle" (varsayılan kapalı): eşleşilen kişi sistem bip sesiyle seni çaldırabilir, sen kabul etmeden hiçbir ses gitmez — otomatik kabul yoktur. Kayıtlı adres eskidiğinde yedek olarak kısa, kimlik doğrulamayan bir "adres kodu". Henüz iki ayrı evde denenmedi |
| Dış adres bulma | İsteğe bağlı tek STUN sorgusu (varsayılan kapalı; bir kez onay verince kutuyu kaldırana kadar hatırlanır; varsayılan sunucu `stun.cloudflare.com:3478`, değiştirilebilir) |
| Gürültü azaltma | Klasik DSP zinciri (yüksek geçiren filtre → gürültü bastırma → kazanç denetimi → sınırlayıcı), varsayılan açık, görüşme sırasında değiştirilebilir. Hafif (varsayılan), klavye/fare sesine yönelik güçlü kip ve isteğe bağlı **Yüksek (yapay zekâ)** kipi (DeepFilterNet3; kendi bilgisayarında çalışır, ağ kullanmaz). İlk gerçek oyun görüşmesinde güçlü kipte tık ve koltuk gıcırtısı hâlâ duyuldu. Test kayıtlarında yapay zekâ kipi bu sesleri kelime aralarında neredeyse siliyor, konuşurken ise yalnız biraz azaltıyor; yaklaşık 43 ms gecikme ekler ve henüz gerçek görüşmede denenmedi |
| Denetimler | Sustur ve sesi kapat; susturulmuşken yakalanan hiçbir ses gönderilmez |
| Kötü ağlar | Uyarlamalı jitter buffer, bit hızı basamakları (64 → 24 kbit/s) ve Opus FEC; yalnız benzetimde ayarlandı, ayar dosyasından kapatılabilir |
| Bas-konuş ve Windows kabuğu | Klavye tuşu ya da fare yan tuşuyla bas-konuş (odak yükseltilmiş pencereye ya da kilit ekranına geçince mikrofonu kapatır), sistem tepsisi, tek örnek, isteğe bağlı Windows ile başlama (varsayılan kapalı) |
| Tam arayüz | Türkçe ya da İngilizce yerel pencere (egui), iki sekme — Görüşme (eşleşme sihirbazı, her görüşme durumu için tek ekran) ve Ayarlar (güven, istatistik ve tanılama "Gelişmiş" altında); cihaz seçimi, mikrofon seviye çubuğu, internetsiz mikrofon testi; ölçülmeyen değerler "—" olarak gösterilir |
| Paketleme | CI'ın ürettiği taşınabilir klasör: statik bağlı exe, gömülü manifest (yükseltme istemez), sertleştirilmiş DLL araması, üçüncü taraf lisans bildirimleri, SHA-256 listesi; ikilide yerel derleme yolu yok |

Şimdiye kadarki gerçek cihaz kanıtı tek bir makine: 30 dakikalık yerel döngü koşusu; kesinti, taşma ve kaçan süre sayısı sıfır. Ayrıntı ve yöntem: [docs/HANDOFF.md](docs/HANDOFF.md).

## 🚧 Henüz yapılmayanlar

- **Daha fazla gerçek görüşme.** İki ev arasında bir görüşme çalıştı (yukarıdaki duruma bakın); başka ağlar, uzun görüşmeler, kötü bağlantı, kulaklık değişimi ve elle test listelerinin kalanı açık.
- **Yankı önleme.** Kulaklık kullan; kulaklık sesi çok açıksa kendi sesinin bir kısmı geri gelebilir.
- **Yeni arayüzün gerçek ekranda görülmesi.** İki sekmeli arayüz, İngilizce metinler, "Hazır bekle", adres kodu ve macOS bas-konuş yazıldı, incelendi ve CI'da yeşil; ama henüz gerçek cihazlarda kullanılmadı.
- **Gerçek bir Windows bilgisayarda sistemli kontroller.** Taşınabilir klasör ve arayüz ilk gerçek görüşmede kullanıldı; ama bas-konuş, tepsi, Windows ile başlatma ve elle kontrol listeleri gözden geçirilmedi.
- Oyun etkisi (ping/FPS) ölçümü ve uyarlamalı ağ mantığının gerçek bağlantıda ayarlanması.
- Kod imzalama ve yükleyici.

## 🔒 Gizlilik sınırları

Tasarımın garanti ettikleri ve edemedikleri:

- Ses iki bilgisayar arasında şifreli gider, hiçbir sunucudan geçmez. Hesap yoktur; geliştiricilere hiçbir veri gönderilmez.
- **Karşı taraf IP adresini öğrenir.** Doğrudan bağlantı böyle çalışır; bunu ancak bir aktarma sunucusu gizleyebilir, o da yok.
- **"Dış adresimi bul" seçeneğini açarsan STUN sunucusu (varsayılan `stun.cloudflare.com`) IP adresini ve sorgu zamanını görür.** Sesi hiç görmez. Ayrı evler arasında bu seçenek çoğunlukla gerekir; yani "hiç sunucu yok" ancak aynı ağda ya da ulaşılabilir bir adres varken doğrudur.
- **Davet, yanıt ve adres kodları ağ adreslerini içerir** (ev içi ağ adresleri dahil). Kodları yalnız eşleşeceğin kişiye gönder.
- Eşleşme, dört kelime karşılaştırması kadar güvenlidir: kelimeleri karşılaştırmadan onaylarsan daveti ele geçirmiş bir saldırgan fark edilmez.
- İndirilen dosyalar kod imzalı değildir; SHA-256 listesi bozuk indirmeyi gösterir ama dosyayı kimin yayımladığını kanıtlamaz.

## ⚠️ Bilinen sınırlar

- Ana hedef Windows 10/11 x64. macOS (Apple Silicon, 14.2+) imzasız bir deneme sürümüdür.
- Tam iki kişi ve tek kayıtlı kişi. Grup görüşmesi yok.
- IPv6 isteğe bağlıdır ve varsayılan kapalıdır (Ayarlar → Bağlantı; yalnız iki tarafta da IPv6 varsa işe yarar ve gerçek bir IPv6 internet bağlantısında henüz denenmedi). UDP'yi engelleyen ağlarda (bazı okul ve şirket ağları) çalışmaz.
- Delik açma bazı NAT türleri arasında çalışmaz (örneğin iki taraf da operatör düzeyinde NAT arkasındaysa). **Aktarma (relay) sunucusu yok**; bu bilinçli bir tercih. Bkz. [ADR-002](docs/adr/ADR-002-baglanti-ve-davet.md), Ek B.
- İkililer kod imzalı değil. Windows Akıllı Uygulama Denetimi engelleyebilir.
- Bağımsız bir güvenlik denetimi yapılmadı. Hassas iletişim için buna güvenmeyin.

## 🚀 Denemek için

Ön sürüm derlemelerini CI üretir: [Actions](../../actions) altındaki en son yeşil **ci** koşusunu açın ve `sefavoice-portable-windows-x64` çıktısını indirin: içinde `SefaVoice.exe`, `BENİOKU.txt`, lisans bildirimleri ve `SHA256SUMS` dosyası olan bir klasör. (`sefavoice-dev-windows-x64`, `call.exe` test aracını içeren geliştirici derlemesidir.) Çıktılar 30 gün sonra silinir ve indirmek için GitHub girişi gerekir.

İki kişi de aynı derlemeyi kullanmalı.

**macOS deneme sürümü (Apple Silicon):** CI koşuları ayrıca `sefavoice-macos-arm64-trial` çıktısını üretir: macOS 14.2 ve sonrası için imzasız (ad-hoc imzalı) bir `SefaVoice.app` ve Gatekeeper adımlarını anlatan `BENIOKU.txt`. Bas-konuş ve kısayol tuşları yalnız dinleyen bir olay dinleyicisiyle vardır (macOS "Girdi İzleme" izni gerekir, yalnız düğmeye basınca istenir; yazıldı ve CI'da derlendi ama **henüz gerçek bir Mac'te denenmedi**); tepsi simgesi ve bilgisayarla başlatma yoktur. Gerçek bir M1 Mac'te şimdilik yalnızca mikrofon testi ve ilk gerçek görüşme için kullanıldı; elle test listesinin kalanı açık. Mac–Windows görüşmesi için iki çıktıyı da aynı koşudan alın. Ayrıntı: [ADR-011](docs/adr/ADR-011-macos-deneme-surumu.md).

## 🛠️ Kaynaktan derleme

Gerekenler: Windows 10/11 x64, Rust ([rust-toolchain.toml](rust-toolchain.toml) içinde sabitlenen sürüm, MSVC araç zinciri), Visual Studio Build Tools (C/C++) ve CMake (Opus için).

```
cargo build --release --locked
```

CI'ın her push'ta çalıştırdığı denetimler:

```
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
cargo build --release --locked
cargo deny check
cargo audit
```

İkinci kişi olmadan hızlı ses denemesi (kendi mikrofonunuzu, şifreli hattın tamamından geçmiş hâliyle duyarsınız):

```
target\release\call.exe --local --secs 60
```

## 🤖 Nasıl geliştiriliyor?

Proje, yapay zekâ ajanlarıyla ama sıkı bir süreçle geliştiriliyor:

1. Her iş bir **görev dosyasıyla** tanımlanır: kapsam, yetkili dosyalar, kabul kriterleri — [docs/tasks/](docs/tasks/).
2. Kodu bir geliştirici ajan yazar ve test eder.
3. Kodu **yazmamış olan** ayrı bir ajan bağımsız inceler; bulgu raporlar, kod değiştirmez.
4. Kritik ya da yüksek önemde bulgu açıkken görev kabul edilmez. Bulgular ve kararlar [docs/REVIEW.md](docs/REVIEW.md) dosyasında tutulur.
5. CI sonucu ile gerçek cihaz sonucu ayrı raporlanır. Çalıştırılmamış test "geçti" yazılmaz.

Mimari kararların gerekçeleri [docs/adr/](docs/adr/) altında, tehdit modeli [docs/SECURITY.md](docs/SECURITY.md) dosyasındadır.

**Dil notu:** proje belgeleri ve eski commit iletileri Türkçedir. Yeni commit iletileri İngilizce yazılır.

## 🗂️ Depo düzeni

| Yol | İçerik |
|---|---|
| `crates/sv-app` | Uygulama (pencere, pano) |
| `crates/sv-engine` | Ses hattı ve oturum durum makinesi |
| `crates/sv-net` | QUIC iletimi, davetler, NAT geçişi, STUN |
| `crates/sv-audio-io` | WASAPI yakalama ve çalma |
| `crates/sv-codec`, `crates/sv-jitter` | Opus ve jitter buffer |
| `crates/sv-dsp`, `crates/sv-dsp-core`, `crates/sv-ai` | Ses işleme ve gürültü bastırma |
| `crates/sv-secrets` | Şifreli kimlik ve eş kaydı |
| `crates/sv-core` | Ortak sözleşmeler ve tipler |
| `crates/sv-tools` | Test ve ölçüm araçları (`call`, `loopback`, …) |
| [fuzz/](fuzz/) | Güvenilmeyen girdi ayrıştırıcılarının fuzz hedefleri |
| [docs/](docs/) | Plan, mimari, kararlar (ADR), güvenlik, test planı, durum |
| [spikes/](spikes/) | Tasarımı doğrulamak için yazılmış atılabilir denemeler ve sonuçları |

## 🔒 Güvenlik

Bir güvenlik sorunu bulursanız lütfen herkese açık bir issue açmak yerine GitHub'ın **Report a vulnerability** özelliğini kullanın.

## 📄 Lisans

[MIT](LICENSE). Bağımlılıkların lisansları kendi sahiplerine aittir.
