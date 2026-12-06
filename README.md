# SefaVoice

İki kişi için Windows'ta çalışan, şifreli, düşük gecikmeli, **sunucusuz** (P2P) sesli görüşme uygulaması. Oyun oynarken konuşmak için tasarlanıyor: doğal ses, oyunun ping ve FPS'ine dokunmamak ve üçüncü taraf bir servise bağımlı olmamak öncelikli.

*A Rust-native, encrypted, low-latency peer-to-peer voice chat for two people on Windows. No accounts, no servers, no telemetry. Early development — not usable yet.*

> **Durum: erken geliştirme.** Henüz çalıştırılabilir bir uygulama yok. Planlama ve risk denemeleri bitti, proje iskeleti kuruluyor. Güncel durum: [docs/STATUS.md](docs/STATUS.md).

## Neden?

Hazır sesli sohbet uygulamaları bir şirketin sunucusundan geçer, hesap ister ve arka planda bir tarayıcı motoru çalıştırır. SefaVoice'un hedefi tersini yapmak:

- **Doğrudan bağlantı.** Ses iki bilgisayar arasında gider; arada sunucu yoktur.
- **Uçtan uca şifreli.** QUIC / TLS 1.3 üzerinde, karşı tarafın anahtarı sabitlenerek. Kendi kriptografimizi yazmıyoruz.
- **Hesap, telemetri, ses kaydı yok.** Uygulama varsayılan olarak hiçbir dış sunucuya istek atmaz.
- **Hafif.** Saf Rust; Electron, tarayıcı motoru ya da ek çalışma zamanı yok. Arayüz gizliyken çizim yapmaz.
- **Taşınabilir.** Kurulum gerektirmeyen tek klasör.

## Planlanan özellikler

| Alan | Hedef |
|---|---|
| Ses | Opus 48 kHz, 20 ms; uyarlamalı jitter buffer; kayıp gizleme ve FEC |
| Gürültü bastırma | Kapalı / hafif (klasik DSP) / yapay zekâ destekli (CPU üzerinde, çevrimdışı) |
| Bağlantı | Aynı ağ, port yönlendirme, IPv6, NAT delme; isteğe bağlı STUN (varsayılan kapalı) |
| Eşleşme | Kopyala-yapıştır davet kodu + iki tarafta doğrulama kelimeleri |
| Kullanım | Bas-konuş, sistem tepsisi, cihaz değişiminde kesintisiz devam |

Bunlar hedeftir, ölçülmüş sonuç değildir. Ölçümler yapıldıkça [docs/PERFORMANCE.md](docs/PERFORMANCE.md) dosyasına donanım ve yöntemle birlikte yazılır.

## Nasıl geliştiriliyor?

Proje, yapay zekâ ajanlarıyla ama sıkı bir süreçle geliştiriliyor:

1. Her iş bir **görev dosyasıyla** tanımlanır: kapsam, yetkili dosyalar, kabul kriterleri — [docs/tasks/](docs/tasks/).
2. Kodu bir geliştirici ajan yazar ve test eder.
3. Kodu **yazmamış olan** ayrı bir ajan bağımsız inceler; kod değiştirmez, yalnızca bulgu raporlar.
4. Kritik ya da yüksek önemde bulgu açıkken görev kabul edilmez. Bulgular ve kararlar [docs/REVIEW.md](docs/REVIEW.md) dosyasında tutulur.

Mimari kararların gerekçeleri [docs/adr/](docs/adr/) altında, tehdit modeli [docs/SECURITY.md](docs/SECURITY.md) dosyasındadır.

## Depo düzeni

| Yol | İçerik |
|---|---|
| [docs/](docs/) | Plan, mimari, kararlar (ADR), güvenlik, test planı, durum |
| [spikes/](spikes/) | Tasarımı doğrulamak için yazılmış atılabilir denemeler ve sonuçları |
| `crates/` | Uygulamanın kendisi (kurulum aşamasında) |

## Derleme

Henüz derlenecek bir uygulama yok. İskelet tamamlandığında gereksinimler: Windows 10/11 x64, Rust (stable, MSVC), CMake.

## Güvenlik

Bir güvenlik sorunu bulursanız lütfen herkese açık bir issue açmak yerine GitHub'ın "Report a vulnerability" özelliğini kullanın. Bu proje bağımsız bir güvenlik denetiminden geçmemiştir; kritik iletişim için kullanmayın.

## Lisans

[MIT](LICENSE). Bağımlılıkların lisansları kendi sahiplerine aittir.
