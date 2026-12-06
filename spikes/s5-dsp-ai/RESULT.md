# S5 — DSP/AI (T000) — SONUÇ: ÇALIŞTIRILAMADI (ortam engeli)

Tarih: 2026-12-06 · PC-A: Ryzen 7 7800X3D, 31 GB, Windows 11 Pro 10.0.26300 · rustc 1.100.1 · PC-B: ÇALIŞTIRILAMADI (yok)

## Engel
Smart App Control zorlama kipinde (bkz. `../s4-opus/RESULT.md`). Bu klasördeki bağımlılıksız `src/main.rs` (hello world) `cargo run --release` ile derlendi (0.22 s) ama çalıştırılamadı:
`could not execute process ...\SefaVoice-build\s5\release\s5-dsp-ai.exe (never executed) — Uygulama Denetimi ilkesi bu dosyayı engelledi. (os error 4551)`.
sonora / DFN3 / nnnoiseless ölçümü yapılmadı. `src/main.rs` şu an yalnızca bu yoklamadır.

## Yalnızca bağımlılık çözümüyle tespit edilenler (`cargo generate-lockfile`, çalıştırma yok)
| Kalem | Bulgu |
|---|---|
| `sonora` | 0.3.0, BSD-3-Clause, rust-version 1.91 |
| `nnnoiseless` | 0.5.2, BSD-3-Clause (`default-features = false`) |
| `deep_filter` (libDF) | git `https://github.com/Rikorose/DeepFilterNet`, `branch=main` → **rev `7b14b895fe7fc42cab72b4a4c1e49c982bd6404b`**, sürüm 0.5.7-pre, MIT/Apache-2.0; Cargo.toml artık bu `rev` ile sabit |
| tract | tract-core/onnx/pulse **0.21.20** |
| DFN3 ağırlıkları | **cargo git checkout'unun içinde geliyor**: `libDF/src/tract.rs:86` → `include_bytes!("../../models/DeepFilterNet3_onnx.tar.gz")` (dosya 7 983 136 bayt, LFS işaretçisi değil). Feature `default-model`. Ek indirme gerekmiyor. Derleme/yükleme DOĞRULANMADI |
| Kilit dosyası | 181 paket kilitlendi |

## Yapılamayanlar
Başlatma, 10 ms frame süreleri (medyan/p99/maks), ısınma, sıcak yolda allocation sayımı, DFN3 hop/gecikme/RTF/yükleme süresi/bellek, nnnoiseless süresi, ADR-005 ölçütü (p99 < frame periyodunun %50'si): hepsi **ÇALIŞTIRILAMADI**.
