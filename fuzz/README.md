# sv-fuzz — ayrıştırıcı fuzz hedefleri (T004)

Ağdan ve diskten gelen girdileri ayrıştıran kodun libFuzzer hedefleri. Bu crate **kök
workspace'in üyesi değildir** (kendi `[workspace]`'i ve `Cargo.lock`'u var); ürün derlemesine,
`cargo test --workspace`'e ve dağıtılan ikililere girmez.

| Hedef | Ayrıştırıcı | `-max_len` |
|---|---|---|
| `datagram` | `sv_core::net::datagram` (ses/alıcı raporu datagramı) | 1400 |
| `control_frame` | `sv_core::net::control` (önek + gövde, `ControlMessage::decode_body`) | 4096 |
| `invite_text` | `sv_net::invite::InviteCode::decode` (metin, base32) | 600 |
| `invite_binary` | `sv_net::invite::InviteCode::decode_binary` (ilk bayt `0xFF` ise geçerli sağlama toplamı eklenip gövde de sınanır) | 300 |
| `secrets_record` | `sv_secrets::store::SecretRecord::decode` (DPAPI sonrası düz metin blob; v1 78 B, v2 171 B, v3 203 B — T016-B adres kanıt zamanları) | 256 |
| `response_code` | `sv_net::invite::ResponseCode::decode` / `decode_binary` (T010 iki yönlü davet yanıt kodu) | 600 |
| `stun_response` | `sv_net::discovery::stun::parse_binding_response` (T010; güvenilmeyen STUN yanıtı, işlem kimliği girdiden) | 600 |

`response_code` hedefi T016-C'den beri adres kodunu da sınar (`sv_net::invite::AddressCode::decode` / `decode_binary`, `SVA1` + base32; çözülen kod gidiş-dönüş denetlenir) — ayrı hedef yoktur.

`seeds/<hedef>/` elle/`src/bin/gen_seeds.rs` ile üretilmiş tohumlar, `corpus/<hedef>/` fuzz
koşusunun bulduğu küçültülmemiş derlem (sürüm denetiminde; regresyon koşusu bunu okur).

## Lisans notu

`libfuzzer-sys` (=0.4.13; Apache-2.0 / MIT, gömülü libFuzzer kaynağı **NCSA**) **yalnızca bu
dağıtılmayan fuzz aracı için ONAYLIDIR**. Ürün crate'lerine ve dağıtılan ikililere girmez; bu
yüzden kök `deny.toml` lisans beyaz listesine NCSA eklenmez.

## Derleme (stable toolchain, `cargo-fuzz` gerekmez)

`cargo fuzz` nightly ister; aynı enstrümantasyon stable'da sancov geçişiyle elde edilir.
`--target` **zorunludur**: verilmezse `RUSTFLAGS` build script'lerine de uygulanır ve onlar
libFuzzer sembolleri olmadan bağlanamaz.

```sh
cd fuzz
RUSTFLAGS="-Cpasses=sancov-module \
  -Cllvm-args=-sanitizer-coverage-level=4 \
  -Cllvm-args=-sanitizer-coverage-inline-8bit-counters \
  -Cllvm-args=-sanitizer-coverage-pc-table \
  -Cllvm-args=-sanitizer-coverage-trace-compares \
  --cfg fuzzing" \
cargo build --release --locked --target x86_64-unknown-linux-gnu \
  --bin datagram --bin control_frame --bin invite_text --bin invite_binary --bin secrets_record \
  --bin response_code --bin stun_response
```

`gen_seeds` (tohum üretici, libFuzzer'sız) sancov bayraklarıyla **bağlanamaz**; ayrıca ve
bayraksız çalıştırılır: `cargo run --release --locked --bin gen_seeds -- <çıkış-dizini>`.
`secrets_record` tohumları belirlenimcidir (v1 `no_peer`/`peer` sabit baytlarla; v2
`v2_no_peer`/`v2_peer_no_addrs`/`v2_peer_addrs`/`v2_peer_4_addrs` T016-B öncesi kodlayıcının
sabit dosyaları; v3 `v3_*` ürün kodlayıcısıyla — `v3_peer_addrs_proven` ve
`v3_peer_4_addrs_mixed` depoya elle eklendi, aynı biçimi üreticinin `v3_peer_4_addrs_proven`'ı
yazar); `control_frame/m10` T016-B `CallAccepted` (0x0B);
`invite_*` tohumları her koşuda değişir (davet rastgele değer içerir).

İkililer: `target/x86_64-unknown-linux-gnu/release/<hedef>`. Release profilinde
`overflow-checks` ve `debug-assertions` açıktır (taşma/iddia = çökme). Adres temizleyici
(ASan) kullanılmaz: hedefler güvenli Rust'tır; panik libFuzzer'da çökme sayılır.
Windows'ta derleme denenmedi (libFuzzer Linux'ta koşturuldu).

## Uzun koşu

```sh
cd fuzz
t=control_frame   # her hedef için; -max_len değeri yukarıdaki tablodan
mkdir -p corpus/$t artifacts/$t
target/x86_64-unknown-linux-gnu/release/$t -max_total_time=3600 -max_len=4096 \
  -rss_limit_mb=2048 -timeout=10 -print_final_stats=1 -artifact_prefix=artifacts/$t/ \
  corpus/$t seeds/$t
```

## Koşu kaydı

- **Tarih:** 2026-12-07. **Komut:** yukarıdaki uzun koşu, 5 hedef eşzamanlı (her biri tek
  süreç), `-max_total_time=3600`.
- **Donanım:** Linux kapsayıcı, 4 vCPU Intel Xeon @ 2.30 GHz; `rustc 1.100.1`.
- **Sonuç:** hiçbir hedefte çökme, zaman aşımı ya da bellek aşımı yok (`artifacts/` boş).

| Hedef | Çalıştırma | Süre | exec/s | cov | Çökme | Tepe RSS |
|---|---|---|---|---|---|---|
| `control_frame` | 1 147 673 215 | 3601 s | 318 709 | 88 | 0 | 28 MB |
| `datagram` | 6 195 898 802 | 3601 s | 1 720 605 | 28 | 0 | 27 MB |
| `invite_binary` | 721 605 252 | 3601 s | 200 390 | 216 | 0 | 28 MB |
| `invite_text` | 1 635 013 246 | 3601 s | 454 044 | 213 | 0 | 28 MB |
| `secrets_record` | 6 719 269 803 | 3601 s | 1 865 945 | 21 | 0 | 27 MB |

`cov` libFuzzer'ın kapsanan kenar sayısıdır (hedefin kendi kod yolu; küçük ayrıştırıcılarda
düşük olması beklenir). CI'da fuzz koşusu yoktur; uzun koşu elle yapılır ve buraya eklenir.

## Kısa regresyon koşusu (derlem bir kez okunur)

`-runs=0`: libFuzzer derlemi ve tohumları **yalnızca bir kez** çalıştırır, mutasyon yapmaz;
her girdide çökme/panik varsa sıfırdan farklı kodla çıkar.

```sh
cd fuzz
for t in datagram control_frame invite_text invite_binary secrets_record; do
  target/x86_64-unknown-linux-gnu/release/$t -runs=0 corpus/$t seeds/$t || exit 1
done
```

Ayrıştırıcı değiştiren her görev bu regresyonu çalıştırıp sonucu raporuna yazar.

Son regresyon: 2026-12-07 (T004 düzeltme turu, `sv-net` değişikliklerinden sonra yeniden
derlenmiş ikililerle): 5 hedefin tümü çıkış kodu 0 (`datagram` 12, `control_frame` 378,
`invite_text` 435, `invite_binary` 86, `secrets_record` 8 girdi).
