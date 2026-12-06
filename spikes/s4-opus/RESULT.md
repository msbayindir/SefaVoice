# S4 — Opus (T000) — SONUÇ: ÇALIŞTIRILDI (yalnızca GitHub Actions runner'ında)

**Özet:** `opus` 0.4.0 + `opusic-sys` 0.7.9 (gömülü libopus **1.6.1**) MSVC'de cmake 4.5 ile ek ortam değişkeni olmadan derlendi ve çalıştı. LBRR (in-band FEC) bit akışında gerçekten üretiliyor ve kurtarma PLC'ye göre 15–26 dB SNR kazandırıyor (sentetik sinyal). Önemli bulgu: **FEC=1 iken libopus 1.6.1 64 kbps'de bile hybrid FB + LBRR üretiyor** (plp ≥ 10'da 0 CELT; plp = 5'te 54/3000 CELT paketi); `packet_loss_perc = 0` iken FEC=1 hiç LBRR üretmiyor. ADR-004 geçersiz kılınmıyor; profil gerekçesi güncellenmeli (aşağıda).

## Ortam (bu sayıların ait olduğu donanım)
| Kalem | Değer |
|---|---|
| Donanım | **GitHub-hosted `windows-latest` runner (paylaşımlı vCPU) — PC-A/PC-B DEĞİL** |
| CPU | AMD EPYC 7763, 1 çekirdek / 2 mantıksal (runner raporu), 2445 MHz |
| RAM / OS | 8 GiB / Windows Server 2025 Datacenter 10.0.26100, imaj win25-vs2026 20261129.326.1 |
| Araç zinciri | rustc 1.100.1, cargo 1.100.1, cmake 4.5.0, Ninja (Chocolatey) var, MSVC (VS 2026 imajı) |
| Koşular | run 47702753767 (commit 6789f26), run 47704311245 (commit 748a52e, S4 kodu aynı). İki koşunun `s4_matrix.csv` bit akışı sütunları (mod, bant, bitrate, LBRR, SNR; ilk 25 sütun) **birebir aynı** (deterministik). Aşağıdaki süre tablosu run 1'dendir; run 2 aynı CPU'da (EPYC 7763) encode medyan 246.5 / p99 467.9 µs, decode 39.0 / 68.4 µs verdi. |
| PC-A | **ÇALIŞTIRILAMADI** — Smart App Control yerel imzasız ikilileri engelliyor (`os error 4551`) |
| PC-B | **ÇALIŞTIRILAMADI** — erişim yok |

Komutlar (CI, `spikes/s4-opus` içinde): `cargo test --release --locked` · `cargo run --release --locked -- results` · `cargo run --release --locked --features dred,osce -- results-dnn --probe-only` (başarısızlığa toleranslı adım).
Ham çıktılar: Actions artifact `s4-results` (`s4_report.txt`, `s4_matrix.csv`, `env.txt`, `test.txt`, `results-dnn/probe.txt`).

**Sinyaller sentetiktir, konuşma DEĞİLDİR** (`src/signals.rs`: kaynak-filtre "speech_like", sessizlik −70 dBFS, beyaz/pembe gürültü −30 dBFS, klavye benzeri tıklar). Mod kararları gerçek konuşmada farklı çıkabilir; T003'te gerçek konuşma kaydıyla tekrar edilmeli.

## Derlenebilirlik (donanımdan bağımsız, bağlayıcı)
| Kalem | Sonuç |
|---|---|
| `opusic-sys` 0.7.9 `bundled` (cmake) MSVC | GEÇTİ — `CMAKE_POLICY_VERSION_MINIMUM` gerekmedi (libopus `cmake_minimum_required(3.16)`) |
| Testler | 5/5 geçti (`toc_table`, `lbrr_flag_parser_consistent_with_settings`, `version_is_1_6`, sinyal testleri) |
| `cargo fmt --check`, `cargo clippy --release --all-targets -- -D warnings` | run 4'te GEÇTİ (run 3'te clippy 3 bulgu verdi: `doc_lazy_continuation`, 2× `chunks_exact_to_as_chunks`; düzeltildi) |
| `probe_dnn` decoder oluşturma | null/hata denetimi eklendi (inceleme D4) |
| Çalışma zamanı sürüm dizesi | `libopus 1.6.1` |
| `--features dred,osce` derlemesi | GEÇTİ (42 s; DNN ağırlıkları kaynakta gömülü, indirme yok) |

## DRED / OSCE CTL yoklaması (ham `opusic-sys` FFI)
| Derleme | `OPUS_SET_DRED_DURATION(100)` | dec `OPUS_SET_OSCE_BWE(1)` | dec `SET_COMPLEXITY(10)` | DRED ayrıştırma |
|---|---|---|---|---|
| varsayılan | −5 (UNIMPLEMENTED) | −5 | 0 | — |
| `dred,osce` | 0 (OK) | 0 (OK) | 0 | 32 kbps hedef, plp 20: ortalama paket 74.2 B; son pakette `opus_dred_parse` → 18000 örnek DRED (dred_end=8400) |

`opus` 0.4 sarmalayıcısında DRED/OSCE API'si yok; yalnızca ham FFI ile erişilebilir. Kalite etkisi ölçülmedi (T009 kapsamı).

## Mod histogramı — speech_like, 60 s = 3000 frame / yapılandırma (VBR, complexity 10, DTX kapalı)
Tüm paketler 20 ms mono (uyarı satırı yok). Bant: FEC=0 satırlarının tamamı FB.

| app | kbps | FEC=0 (plp 0/5/10/20) SILK/HYB/CELT | FEC=1 plp=0 | FEC=1 plp=5 | FEC=1 plp=10 | FEC=1 plp=20 |
|---|---|---|---|---|---|---|
| VOIP | 24 | 0/2975/25 … 0/3000/0 | 0/2975/25, LBRR 0 | 0/3000/0, LBRR 0 | **SILK WB 3000**, LBRR 2304 | 14 SILK-WB + 2986 HYB-SWB, LBRR 2304 |
| VOIP | 32 | 0/2939/61 – 0/2944/56 | LBRR 0 | 0/2946/54, LBRR 2252 | 0/3000/0, LBRR 2304 | 0/3000/0, LBRR 2304 |
| VOIP | 40 | 0/2932/68 – 0/2933/67 | LBRR 0 | 0/2946/54, LBRR 2252 | 0/3000/0, LBRR 2304 | 0/3000/0, LBRR 2304 |
| VOIP | 48 | 0/2883/117 – 0/2931/69 | LBRR 0 | 0/2946/54, LBRR 2252 | 0/3000/0, LBRR 2304 | 0/3000/0, LBRR 2304 |
| VOIP | 64 | 0/2583/417 – 0/2608/392 | LBRR 0 | 0/2946/54, LBRR 2252 | 0/3000/0, LBRR 2304 | 0/3000/0, LBRR 2304 |
| AUDIO | 24 | 0/2939/61 – 0/2944/56 | LBRR 0 | 0/2946/54, LBRR 0 | SILK WB 3000, LBRR 2304 | 14 SILK + 2986 HYB-SWB, LBRR 2304 |
| AUDIO | 32–48 | hybrid ağırlıklı (CELT 67–188) | LBRR 0 | 0/2946/54, LBRR 2252 | 0/3000/0, LBRR 2304 | 0/3000/0, LBRR 2304 |
| AUDIO | 64 | **0/0/3000 (tamamı CELT)** | 0/0/3000, LBRR 0 | 0/2946/54, LBRR 2252 | 0/3000/0, LBRR 2304 | 0/3000/0, LBRR 2304 |

Tam tablo (gerçek bitrate, SNR, süreler dahil 80 satır): `s4_report.txt`. Diğer sinyaller (10 s): sessizlik/gürültü FEC=0'da hybrid FB; klavye tıkları FEC=0'da %90+ CELT, FEC=1 plp=10'da tamamı hybrid (24k'da SILK WB); AUDIO 64k FEC=0 her sinyalde tamamı CELT.

Yorum:
- `packet_loss_perc = 0` ile FEC=1 **hiç LBRR üretmiyor** → Dayanıklı profilde plp ≥ 5 zorunlu.
- FEC=1 + plp ≥ 5, 32–64 kbps'de VOIP ve AUDIO'da kodlayıcıyı hybrid'de tutuyor ve LBRR üretiyor: plp=5'te 2946 hybrid + **54 CELT** / 3000 (CELT paketlerinde LBRR yok; LBRR 2252), plp ≥ 10'da 3000 hybrid, 0 CELT (LBRR 2304). ADR-004'teki "64 kbps'de FEC sessizce kapanabilir" varsayımı bu sürüm + sentetik sinyal için plp ≥ 5'te gözlenmedi; DOĞRULANMADI → gerçek konuşmada T003'te tekrar.
- "AUDIO'da LBRR yok" yalnızca **FEC=0** için geçerli (AUDIO 64k FEC0 = %100 CELT). AUDIO 64k **FEC=1 + plp ≥ 5'te hybrid + LBRR** var (plp=5: 2946 HYB/54 CELT, LBRR 2252; plp ≥ 10: 3000 HYB, LBRR 2304).
- 24 kbps + FEC + plp = 5 **LBRR üretmiyor** (bitrate FEC eşiğinin altında). 24 kbps + FEC: **plp = 10'da tamamen SILK WB'ye (8 kHz) düşüyor** (3000/3000); plp = 20'de 14 SILK-WB + 2986 hybrid-**SWB** (FB değil). İki durumda da bant daralıyor; Dayanıklı için alt sınır 32 kbps olmalı.
- LBRR, aktif (VAD) frame'lerde üretiliyor: 2304/3000 = %76.8; kalan frame'ler sentetik sinyalin duraklarıdır.

## LBRR kanıtı (doğrudan + dolaylı)
- **libopus ile çapraz doğrulama (run 4, 47708415914, commit d658f11):** kendi range-decoder ayrıştırıcımız her pakette libopus `opus_packet_has_lbrr()` ile karşılaştırıldı. 80 speech_like yapılandırması (240000 paket): bizimki 64096, libopus 64096, **uyuşmazlık 0**, libopus hatası 0. Tüm 400 yapılandırmada (diğer sinyaller dahil) uyuşmazlık toplamı 0. Test `lbrr_flag_parser_consistent_with_settings` artık paket bazında uyuşmayı da doğruluyor (geçti). Run 4'ün bit akışı sütunları run 1 ile birebir aynı (deterministik).
- **Doğrudan:** SILK başlığının range-decoder ile okunan LBRR bayrağı FEC=0 satırlarının hepsinde 0, FEC=1 & plp ≥ 5 satırlarında 2252–2304 paket. Test `lbrr_flag_parser_consistent_with_settings` bunu doğruluyor.
- **Dolaylı (kurtarma):** her 10. paket düşürüldü (k mod 10 = 5); `decode(pkt[k+1], fec=true)` ile PLC (`decode(&[])`) referans (kayıpsız) çözüme karşı SNR:

| Yapılandırma | düşen aktif frame | sonraki pakette LBRR | FEC SNR | PLC SNR |
|---|---|---|---|---|
| VOIP 24k FEC1 plp10 | 209 | 209 | 18.20 dB | 2.10 dB |
| VOIP 32k FEC1 plp10 | 212 | 212 | 19.60 dB | 2.09 dB |
| VOIP 40k FEC1 plp10 | 212 | 212 | 22.02 dB | 2.09 dB |
| VOIP 64k FEC1 plp10 | 213 | 213 | 26.89 dB | 2.16 dB |
| VOIP 64k FEC1 plp20 | 213 | 213 | 28.59 dB | 2.13 dB |
| herhangi FEC=0 | ~212 | 0 | = PLC (≈2 dB) | ≈2 dB |

## Süreler (release, complexity 10; **runner donanımı, PC-A/PC-B kabul ölçümü DEĞİL**)
| Ölçüm | n | medyan | p99 | maks |
|---|---|---|---|---|
| Encode, 80 yapılandırma toplamı | 240000 | 246.4 µs | 465.8 µs | 22466.6 µs (tekil, runner gürültüsü) |
| Decode, 80 yapılandırma toplamı | 240000 | 38.7 µs | 67.0 µs | 980.1 µs |
| Kalite aday VOIP 64k FEC0 plp0 (5×3000) | 15000 | enc 248.3 / dec 42.2 µs | enc 383.1 / dec 69.1 µs | enc 815.0 / dec 280.5 µs |
| Dayanıklı aday VOIP 32k FEC1 plp10 (5×3000) | 15000 | enc 320.2 / dec 37.0 µs | enc 486.8 / dec 70.9 µs | enc 1222.0 / dec 193.4 µs |
| Dayanıklı aday VOIP 40k FEC1 plp10 (5×3000) | 15000 | enc 325.7 / dec 39.3 µs | enc 497.3 / dec 66.7 µs | enc 1237.3 / dec 624.2 µs |

FEC açıkken encode ~%30 daha pahalı. AUDIO 64k (saf CELT) encode medyan 84 µs. Encode p99 20 ms frame periyodunun ~%2.5'i. İlk encode çağrısı 130–690 µs (ısınma etkisi küçük). Kodlayıcı lookahead değeri CSV'de (`lookahead_samples`).

## Karar kuralı sonucu
"Kalite ve Dayanıklı profillerinin gerçek modları kaydedilir": **kaydedildi (sentetik sinyal, runner)**.
- Kalite (VOIP 64k, FEC0): %86 hybrid FB + %14 CELT FB; AUDIO 64k seçilirse %100 CELT.
- Dayanıklı (VOIP 32–40k, FEC1, plp ≥ 5): %98–100 hybrid FB, LBRR aktif frame'lerin tamamında.

## ADR-004 değişiklik önerileri (Fable karar verir)
1. "64 kbps'de FEC sessizce kapanabilir" ifadesi libopus 1.6.1 için şöyle düzeltilmeli: FEC=1 + plp ≥ 5 iken 64 kbps'de de hybrid + LBRR gözlendi (plp=5'te %1.8 CELT paketi, plp ≥ 10'da 0; sentetik); asıl tuzak **plp=0 ile FEC=1'in LBRR üretmemesi**.
2. Dayanıklı profilde `packet_loss_perc` alt sınırı ≥ 5 (ölçülen kayıp 0 olsa bile), bitrate alt sınırı 32 kbps (24k + FEC → WB).
3. Kalite profili için `VOIP` korunmalı; `AUDIO` 64k FEC0 saf CELT'e geçiyor (FEC/LBRR imkânı yok).
4. DRED/OSCE: `opusic-sys` feature'larıyla MSVC'de derleniyor ve CTL'ler OK; sarmalayıcıda API yok → T009'da ham FFI ile değerlendirme mümkün.

## Riskler / açık kalanlar
- Sinyaller sentetik; mod eşikleri gerçek konuşmada farklı olabilir (T003 gerçek kayıt gerektirir).
- Süreler paylaşımlı runner vCPU'sunda; PC-A/PC-B ölçümü SAC çözülene ve PC-B erişilene kadar yok.
- `opus` 0.4 sarmalayıcısının `version()`'ı `unwrap` içeriyor (ürün kodunda dikkat).
