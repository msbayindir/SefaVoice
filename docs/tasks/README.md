# Görev paketleri

Her dosya tek bir Opus geliştirici oturumuna verilebilecek bağımsız bir iş paketidir. Tüm görevler şu an **PLANNED**; durum yalnızca [../STATUS.md](../STATUS.md)'de değişir.

Sıra: `T000 → T001 → (T002 ∥ T003 ∥ T004) → T005 → T006 → T007 [M1] → (T008 ∥ T009 ∥ T010 ∥ T011) → T012 → T013 → T014`

## Ortak kurallar (her görev için geçerli)
- Yalnızca "Yetkili dosyalar"da değişiklik. Kök `Cargo.toml`, `Cargo.lock`, crate `Cargo.toml`/`lib.rs` ve `sv-core` için **entegratör sırası** (Fable'a istek).
- [../../CLAUDE.md](../../CLAUDE.md)'deki gerçek zamanlı ses ve güvenlik kuralları bağlayıcıdır.
- Kararlar ADR'lerde verilmiştir; yeniden araştırılmaz. `DOĞRULANMADI` işaretli noktalar ölçülür ve raporlanır; sonuç bir ADR'yi geçersiz kılıyorsa **dur ve bildir**.
- Commit/push, sistem veya ağ ayarı değişikliği yok.

## Ortak geri alma yöntemi
Görev kendi dalında/worktree'sinde yürür; kabul edilmeden ana dala girmez. Geri alma = dalın birleştirilmemesi ya da birleştirme commit'inin geri alınması. Görev kalıcı durum (ayar dosyası biçimi, tel protokolü sürümü) değiştiriyorsa görev dosyasında ayrıca belirtilir.

## Ortak rapor formatı
```
Görev: Txxx — <ad>            Durum: IMPLEMENTED | BLOCKED
Ortam: CPU / RAM / Windows sürümü / ses cihazı / Rust sürümü
1. Değişen dosyalar (yol + tek satır amaç)
2. Çalıştırılan komutlar ve GERÇEK çıktıları (kısaltılmışsa belirt)
3. Kabul kriterleri: her biri için GEÇTİ / KALDI / ÇALIŞTIRILMADI + kanıt
4. Ölçümler (PERFORMANCE.md §1 kayıt kuralına uygun)
5. DOĞRULANMADI kalemlerinin sonucu
6. Sapmalar: görev dosyasından ayrıldığın her nokta ve gerekçesi
7. Kalan riskler ve önerilen takip işleri
8. Entegratörden istenenler (bağımlılık, sv-core değişikliği)
```

## Ortak reviewer çıktısı
Bulgular `KRİTİK / YÜKSEK / ORTA / DÜŞÜK` + dosya:satır + kanıt (komut çıktısı veya kod alıntısı) + önerilen düzeltme. Reviewer kodu değiştirmez; testleri kendi yeniden çalıştırır. Sonuç [../REVIEW.md](../REVIEW.md)'ye işlenir.
