# SefaVoice — performans

Metrik tanımları, hedefler, ölçüm yöntemi ve sonuç tabloları.

> **Ölçüm durumu (2026-12-21):** aşağıdaki hedef tablolarının "Ölçülen" sütunları hâlâ boştur; "Tahmin" sütunları hesaplanmış değerlerdir. Bugüne kadarki gerçek ölçümler yalnız şunlardır (hiçbiri oyun yükü altında değildir; ağızdan-kulağa gecikme, CPU, RAM, FPS ve ping **ölçülmedi**):
>
> | Tarih | Ne | Tür | Sonuç | Eksikler |
> |---|---|---|---|---|
> | 2026-12-07 | PC-A, `call.exe --local --secs 60` | Gerçek cihaz, tek PC yerel döngü | CLEAN; kaçan süre/taşma/kesinti 0; TX p99 ≤ 256 µs, RX p99 ≤ 128 µs; Opus 55,6 kbps | İşlemci, Windows yapısı, ses cihazı türü kaydedilmedi |
> | 2026-12-07 | PC-A, `call.exe --local --secs 1800` | Gerçek cihaz, tek PC yerel döngü | CLEAN; 90 002 frame; kaçan süre/taşma/kesinti 0; TX p99 ≤ 256 µs (en çok 420 µs), RX p99 ≤ 128 µs; Opus 62,6 kbps | Aynı; oyun yükü yok |
> | 2026-12-07 | T005, sahte cihaz + 30 ms sahte kablo | **Benzetim** (gerçek donanım değil, ağ yok) | Uçtan uca p50 137,7 ms → hat ≈ 107 ms | DSP zinciri (Hafif +7 ms, Güçlü +17 ms) o tarihte yoktu; gerçek ses kartı gecikmesi ve ağ dahil değil |
> | 2026-12-14 | Mac ↔ Windows, iki ev, ≈10 dk | Gerçek görüşme | Kullanıcı izlenimi: sorunsuz, "gecikme neredeyse yok" | Hiçbir sayı ölçülmedi |
>
> Ayrıntılar: [HANDOFF.md](HANDOFF.md) "Güncel devir" bölümleri ve [REVIEW.md](REVIEW.md).

## 1. Ölçüm kaydı kuralı
Her sonuç satırı şunları içerir; eksikse sonuç karşılaştırılamaz sayılır:
tarih · görev/commit · PC (CPU, RAM, GPU) · Windows sürümü/derlemesi · ses cihazı ve bağlantı türü (USB/3.5 mm/Bluetooth) · model ve sürümü · kip/profil · ağ koşulu (tür, RTT, kayıp) · yöntem ve araç sürümü · tekrar sayısı.

## 2. Referans donanım
| | PC-A (oyun bilgisayarı) | PC-B (kardeş) |
|---|---|---|
| CPU | AMD Ryzen 7 7800X3D (2026-12-06, sistem sorgusu) | _bilinmiyor_ |
| RAM / GPU | 31 GB / _kaydedilmedi_ | |
| Windows | 11 Pro 10.0.26300 | |
| Mikrofon / kulaklık | | |
| İnternet (tür, hız, CGNAT?, IPv6?) | | |

## 3. Metrik tanımları
| Metrik | Tanım |
|---|---|
| Ağızdan-kulağa gecikme | Kaynaktaki akustik olay ile uzak kulaklıktaki akustik çıktı arasındaki süre (fiziksel ölçüm). **Ağ RTT'si değildir.** |
| Callback süresi | WASAPI olayından callback dönüşüne; p50/p95/p99/max |
| Frame işleme süresi | TX veya RX pipeline'ında bir frame'in toplam süresi; aşama başına ayrıca |
| Deadline miss | Frame işleme süresi > frame periyodu |
| Underrun / overrun | Render halkası boş / capture halkası dolu; ayrıca `DATA_DISCONTINUITY` sayısı |
| PLC oranı | PLC ile üretilen frame / toplam frame |
| Jitter buffer derinliği | Oynatma anındaki tampon süresi; hedeften sapma |
| Tel bitrate | UDP yükü + IP/UDP başlıkları dahil bayt/s, yön başına |
| Oyun ping farkı | Aynı sunucuya, uygulama açık − kapalı; medyan, p95, p99 |
| FPS farkı | Ortalama FPS, %1 low, frametime p99; uygulama açık − kapalı |

## 4. Hedefler ve sonuçlar
| Alan | Hedef / geçme | Tahmin | Ölçülen PC-A | Ölçülen PC-B |
|---|---|---|---|---|
| Ağızdan-kulağa (iyi ağ, `Hafif`) | ≤140 ms + ağ tek yön; esnek ≤100 ms | 73–142 ms + ağ | | |
| Callback'te allocation | 0 | — | | |
| Underrun/overrun, 60 dk oyun yükü | 0 | — | | |
| TX frame süresi p99 | < 10 ms (20 ms frame'in %50'si) | — | | |
| Opus encode (complexity 10) | — | 0.1–0.5 ms/frame (tahmin, yayınlanmış değil) | | |
| sonora APM | — | ~13 µs/10 ms (yayınlanan, M4 Max; x86 yok) | | |
| DeepFilterNet3 | — | RTF 0.19 (yayınlanan, i5-8250U tek çekirdek) | | |
| Tel bitrate, 64 kbps profil | Tahminin ±%15'i | IPv4 ≈ 89.6 kbps, IPv6 ≈ 97.6 kbps (+ACK ≤12 kbps ters yön) | | |
| Jitter buffer kayması, 60 dk | ±10 ms | — | | |
| Oyun ping farkı (medyan) | ≤ gürültü tabanı; araştırma hedefi +0–2 ms | — | | |
| FPS / %1 low farkı | ≤ gürültü tabanı | — | | |
| UI boşta CPU (gizli) | < %0.2 tek çekirdek | — | | |
| Toparlanma (cihaz/uyku/ağ) | < 5 s | — | | |
| Soak ≥3 saat bellek büyümesi | < 10 MB | — | | |

## 5. Gecikme bütçesi (tahmin)
| Kalem | Tahmin | Ölçülen |
|---|---|---|
| Capture (periyot + motor tamponu) | 10–20 ms | |
| 10 ms → 20 ms frame biriktirme | 0–10 ms | |
| Resampler grup gecikmesi | 1–5 ms | |
| NS (`Hafif` 0–10 ms; DFN3 40 ms) | 0–40 ms | |
| Opus lookahead | ~6.5 ms | |
| Frame süresi | 20 ms | |
| Ağ tek yön | X | |
| Jitter buffer | 20–40 ms | |
| RX→render halkası + render | 15–30 ms | |

40 ms alt ucu varsayılan tasarımla ulaşılamaz; bkz. [PLAN §3.7](PLAN.md).

## 6. Oyun etkisi ölçüm yöntemi
1. Aynı oyun, aynı sunucu/harita, aynı grafik ayarı, arka planda başka yük yok.
2. Koşullar: **K** uygulama kapalı · **S** açık, sessiz · **T** açık, sürekli konuşma. Ayrıca gürültü tabanı için iki ayrı **K** dizisi (A/A).
3. Koşul başına ≥5 koşu, her biri ≥120 s. Sıra karıştırılır.
4. FPS: PresentMon CSV (`MsBetweenPresents`); ortalama FPS, %1 low ve frametime p99 çevrimdışı hesaplanır.
5. Ping: oyun içi ağ grafiği + aynı sunucuya `psping`; medyan, p95, p99.
6. Trafik: uygulama sayaçları + `Get-NetAdapterStatistics` farkı ya da pktmon.
7. Geçme: K ile S/T arasındaki medyan fark ≤ A/A gürültü tabanı.
8. Ayrıca: upload yükü altında (bufferbloat) ve Wi-Fi/Ethernet ayrı ayrı.

Bufferbloat nedeniyle sıfır ek ping garanti edilemez; +0–2 ms iyi ağda araştırma hedefidir.

## 7. Kıyas: Mumble
| Metrik | SefaVoice | Mumble (varsayılan) | Koşul |
|---|---|---|---|
| Ağızdan-kulağa medyan | | | |
| Tel bitrate | | | |
| Oyun FPS / ping farkı | | | |

## 8. Ölçüm günlüğü
| Tarih | Görev | Ne ölçüldü | Sonuç | Kayıt eksiksiz mi (§1) |
|---|---|---|---|---|
| — | — | — | — | — |
