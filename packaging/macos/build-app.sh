#!/usr/bin/env bash
# SefaVoice macOS (Apple Silicon) deneme paketi (T015-B, ADR-011).
#
# Ne yapar (sirasiyla; herhangi bir adim basarisizsa betik durur, cikis kodu != 0):
#   1. cargo build --release --locked --offline --target aarch64-apple-darwin -p sv-app
#      Ayri hedef dizini (varsayilan target/macos-dist). Rust yollari --remap-path-prefix
#      (HOME, RUSTUP_HOME, CARGO_HOME, depo koku, hedef dizini) ile, C kodu (libopus
#      `__FILE__` vb.) -ffile-prefix-map ile yeniden eslenir: ikiliye yerel yol girmesin.
#   2. SefaVoice.app: Contents/MacOS/SefaVoice, Contents/Info.plist (surum crate'ten),
#      Contents/Resources/licenses (cargo-about + egui yazi tipi bildirimleri + depodaki
#      licenses/third-party + Rust std), simge (.icns; yalniz mevcut .ico'dan cevrimdisi
#      uretilebilirse).
#   3. codesign --force --sign - (ad-hoc), codesign -v --strict, plutil -lint.
#   4. Ikilide HOME / depo / CARGO_HOME / RUSTUP_HOME / runner calisma alani / kullanici adi
#      yolu YOK denetimi (bulunursa KIRMIZI; check-pe.ps1'in karsiligi).
#   5. <out>/SefaVoice-macos-arm64/{SefaVoice.app, BENIOKU.txt, README.txt, SHA256SUMS} ve
#      <out>/SefaVoice-macos-arm64.tar.gz (tar yurutme bitini korur).
#
# Ag erisimi YOK (cargo --offline; once `cargo fetch --locked` gerekir), sudo YOK, sistem
# ayari degisikligi YOK. Yalniz macOS'ta calisir (codesign, plutil, iconutil, sips).
#
# Kullanim: packaging/macos/build-app.sh [--out DIR] [--target-dir DIR] [--skip-build]
# Ortam:    SEFAVOICE_REQUIRE_ABOUT=1  cargo-about yoksa DUR (CI); yoksa uyari ile atlanir.
#           CARGO_ABOUT_VERSION        beklenen cargo-about surumu (varsayilan 0.9.3).
#
# Betik metni ASCII'dir; yalniz Info.plist izin metinleri (kullaniciya gorunen) Turkce
# karakter icerir ve arsivdeki BENİOKU.txt adi UTF-8 ile uretilir.

set -euo pipefail

TRIPLE="aarch64-apple-darwin"
APP_NAME="SefaVoice"
BUNDLE_ID="org.sefavoice.trial"
# En dusuk macOS 14.2 (T015 duzeltme 2, M2): CoreAudio'nun AudioHardwareCreateProcessTap
# simgesi (macOS 14.2+) ikilide zayif OLMAYAN bicimde baglaniyor (CI tanilamasi), yani daha
# eski macOS'ta program acilmaz. Info.plist LSMinimumSystemVersion ve
# MACOSX_DEPLOYMENT_TARGET bu degeri kullanir.
MIN_MACOS="14.2"
ABOUT_VERSION="${CARGO_ABOUT_VERSION:-0.9.3}"

die() { echo "HATA: $*" >&2; exit 1; }
step() { echo; echo "=== $*"; }
warn() { echo "UYARI: $*" >&2; }

# --- 0. Girdiler ve on kosullar --------------------------------------------------------
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
ROOT="$(cd "$SCRIPT_DIR/../.." && pwd -P)"
OUT_DIR="$ROOT/target/macos-package"
TARGET_DIR="$ROOT/target/macos-dist"
SKIP_BUILD=0
while [ $# -gt 0 ]; do
    case "$1" in
        --out) OUT_DIR="${2:?--out DIR}"; shift 2 ;;
        --target-dir) TARGET_DIR="${2:?--target-dir DIR}"; shift 2 ;;
        --skip-build) SKIP_BUILD=1; shift ;;
        *) die "bilinmeyen arguman: $1" ;;
    esac
done
mkdir -p "$OUT_DIR" "$TARGET_DIR"
OUT_DIR="$(cd "$OUT_DIR" && pwd -P)"
TARGET_DIR="$(cd "$TARGET_DIR" && pwd -P)"

[ "$(uname -s)" = "Darwin" ] || die "yalniz macOS'ta calisir (uname: $(uname -s))"
for tool in cargo rustc codesign plutil tar; do
    command -v "$tool" >/dev/null 2>&1 || die "'$tool' bulunamadi"
done
if command -v shasum >/dev/null 2>&1; then
    sha256() { shasum -a 256 "$@"; }
elif command -v sha256sum >/dev/null 2>&1; then
    sha256() { sha256sum "$@"; }
else
    die "shasum/sha256sum bulunamadi"
fi

step "ortam"
echo "macOS: $(sw_vers -productVersion 2>/dev/null || echo '?') ($(uname -m))"
rustc -V
cargo -V
echo "hedef: $TRIPLE, en dusuk macOS: $MIN_MACOS"

if [ -n "${RUSTFLAGS:-}" ] || [ -n "${CARGO_ENCODED_RUSTFLAGS:-}" ]; then
    die "RUSTFLAGS/CARGO_ENCODED_RUSTFLAGS tanimli: --config rustflags'i ezer (yol yeniden esleme kaybolur); kaldirin"
fi

# Yerel yollar (ikilide OLMAMASI gerekenler). Sondaki '/' atilir.
trim() { local p="$1"; while [ "${#p}" -gt 1 ] && [ "${p%/}" != "$p" ]; do p="${p%/}"; done; printf '%s' "$p"; }
USER_HOME="$(trim "${HOME:?HOME tanimli degil}")"
CARGO_HOME_DIR="$(trim "${CARGO_HOME:-$USER_HOME/.cargo}")"
RUSTUP_HOME_DIR="$(trim "${RUSTUP_HOME:-$USER_HOME/.rustup}")"
ROOT_DIR="$(trim "$ROOT")"
TARGET_TRIM="$(trim "$TARGET_DIR")"

VERSION="$({ cargo pkgid --offline -p sv-app 2>/dev/null || true; } | sed -n 's/.*[#@]\([0-9][0-9]*\.[0-9][0-9]*\.[0-9][0-9]*\)$/\1/p')"
[ -n "$VERSION" ] || die "sv-app surumu okunamadi (cargo pkgid --offline -p sv-app)"
echo "surum: $VERSION"

BIN="$TARGET_DIR/$TRIPLE/release/sefavoice"

# --- 1. Derleme --------------------------------------------------------------------------
if [ "$SKIP_BUILD" -eq 0 ]; then
    # rustc: birden cok eslesmede SONUNCU kazanir -> genelden ozele. Hedef dizini depo
    # altindaysa depo eslemesi onu da kapsar; disindaysa ayrica eslenir.
    remap=(
        "--remap-path-prefix=$USER_HOME=/home"
        "--remap-path-prefix=$RUSTUP_HOME_DIR=/rustup"
        "--remap-path-prefix=$CARGO_HOME_DIR=/cargo"
        "--remap-path-prefix=$ROOT_DIR=/sefavoice"
    )
    cmap=(
        "-ffile-prefix-map=$USER_HOME=/home"
        "-ffile-prefix-map=$CARGO_HOME_DIR=/cargo"
        "-ffile-prefix-map=$ROOT_DIR=/sefavoice"
    )
    case "$TARGET_TRIM/" in
        "$ROOT_DIR"/*) ;;
        *)
            remap+=("--remap-path-prefix=$TARGET_TRIM=/target")
            cmap+=("-ffile-prefix-map=$TARGET_TRIM=/target")
            echo "ozel hedef dizini depo disinda: yeniden eslemeye eklendi"
            ;;
    esac
    toml=""
    for r in "${remap[@]}"; do
        case "$r" in *"'"*) die "yol tek tirnak iceriyor: $r" ;; esac
        toml="${toml:+$toml, }'$r'"
    done
    # cc/cmake bayraklari bosluktan bolunur: bosluk iceren yol C eslemesinden atlanir (yol
    # denetimi 4. adimda yine yakalar).
    cflags=""
    for f in "${cmap[@]}"; do
        case "$f" in *" "*) warn "'$f' bosluk iceriyor; C eslemesi atlandi" ; continue ;; esac
        cflags="${cflags:+$cflags }$f"
    done

    step "cargo build --release --locked --offline --target $TRIPLE -p sv-app"
    MACOSX_DEPLOYMENT_TARGET="$MIN_MACOS" \
    CFLAGS_aarch64_apple_darwin="$cflags" \
    CXXFLAGS_aarch64_apple_darwin="$cflags" \
    CARGO_TARGET_DIR="$TARGET_DIR" \
        cargo build --release --locked --offline --target "$TRIPLE" -p sv-app \
        --config "target.$TRIPLE.rustflags=[$toml]"
fi
[ -f "$BIN" ] || die "ikili yok: $BIN"
echo "ikili: $(wc -c < "$BIN" | tr -d ' ') bayt"
file "$BIN" || true
if command -v lipo >/dev/null 2>&1; then
    archs="$(lipo -archs "$BIN")"
    echo "mimari: $archs"
    [ "$archs" = "arm64" ] || die "beklenen mimari arm64, bulunan: $archs"
fi

# Tanilama (bilgi amacli; HICBIR ZAMAN betigi durdurmaz). Ikilinin bildirdigi en dusuk
# surum ($MIN_MACOS beklenir) ve macOS 14.2'de gelen bir simgenin
# (AudioHardwareCreateProcessTap) zayif (weak) baglanip baglanmadigi ham satirlarla
# yazilir. Onceki CI calismasi "minos 11.0" ve zayif olmayan bir baglama gosterdi; en dusuk
# surum bu yuzden 14.2'ye cekildi (M2). 14.2 alti macOS'ta acilmamasi beklenir; gercek
# cihazda denenmedi (DOGRULANMADI).
diagnose_binary() {
    echo "--- en dusuk macOS (LC_BUILD_VERSION / LC_VERSION_MIN_MACOSX)"
    if command -v vtool >/dev/null 2>&1; then
        vtool -show-build "$BIN" 2>&1 || echo "(vtool calismadi)"
    fi
    if command -v otool >/dev/null 2>&1; then
        otool -l "$BIN" 2>/dev/null | grep -A4 -E 'LC_BUILD_VERSION|LC_VERSION_MIN_MACOSX' \
            || echo "(otool -l: yukleme komutu bulunamadi)"
    else
        echo "(otool yok)"
    fi
    echo "--- AudioHardwareCreateProcessTap icin ice aktarma (ham satirlar)"
    local found=0
    if command -v nm >/dev/null 2>&1; then
        # nm -m: tanimsiz simgelerde "(weak external)" / "(from CoreAudio)" bilgisi.
        if nm -um "$BIN" 2>/dev/null | grep -F AudioHardwareCreateProcessTap; then
            found=1
        fi
    else
        echo "(nm yok)"
    fi
    if command -v dyld_info >/dev/null 2>&1; then
        # dyld_info -imports: "[weak-import]" isareti.
        if dyld_info -imports "$BIN" 2>/dev/null | grep -F AudioHardwareCreateProcessTap; then
            found=1
        fi
    fi
    if [ "$found" -eq 0 ]; then
        echo "AudioHardwareCreateProcessTap ice aktarilmiyor (ya da araclar okuyamadi)"
    fi
}
step "tanilama: en dusuk macOS surumu ve zayif baglama (bilgi amacli)"
diagnose_binary || echo "(tanilama tamamlanamadi; betik devam ediyor)"

# --- 2. Paket ----------------------------------------------------------------------------
STAGE="$OUT_DIR/$APP_NAME-macos-arm64"
APP="$STAGE/$APP_NAME.app"
TARBALL="$OUT_DIR/$APP_NAME-macos-arm64.tar.gz"
rm -rf "$STAGE" "$TARBALL"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources/licenses"
cp "$BIN" "$APP/Contents/MacOS/$APP_NAME"
chmod 755 "$APP/Contents/MacOS/$APP_NAME"
LIC="$APP/Contents/Resources/licenses"

# Simge: mevcut Windows simgesi (.ico, ici PNG) -> iconset -> .icns. Yalniz macOS'un kendi
# araclariyla (iconutil), cevrimdisi. Basarisizsa simgesiz devam edilir (uyari).
ICON_KEY=""
make_icns() {
    local ico="$ROOT/crates/sv-app/res/sefavoice.ico"
    local work="$TARGET_DIR/iconset-work"
    local set="$work/$APP_NAME.iconset"
    command -v iconutil >/dev/null 2>&1 || { warn "iconutil yok"; return 1; }
    [ -f "$ico" ] || { warn ".ico yok"; return 1; }
    rm -rf "$work" && mkdir -p "$set"
    # ICONDIR: 6 bayt baslik (sayi @4), 16 baytlik girdiler (genislik @0, boyut @8, ofset @12).
    local count i base w size off
    count=$(od -An -t u2 -j 4 -N 2 "$ico" | tr -d ' ')
    [ -n "$count" ] && [ "$count" -ge 1 ] && [ "$count" -le 32 ] || { warn ".ico girdi sayisi gecersiz"; return 1; }
    for ((i = 0; i < count; i++)); do
        base=$((6 + 16 * i))
        w=$(od -An -t u1 -j "$base" -N 1 "$ico" | tr -d ' ')
        [ "$w" -eq 0 ] && w=256
        size=$(od -An -t u4 -j $((base + 8)) -N 4 "$ico" | tr -d ' ')
        off=$(od -An -t u4 -j $((base + 12)) -N 4 "$ico" | tr -d ' ')
        dd if="$ico" of="$work/$w.png" bs=1 skip="$off" count="$size" 2>/dev/null
        # Yalniz PNG girdileri (BMP girdisi iconutil'e verilmez).
        [ "$(head -c 4 "$work/$w.png" | od -An -t x1 | tr -d ' ')" = "89504e47" ] || rm -f "$work/$w.png"
    done
    local pair
    for pair in 16:icon_16x16 32:icon_16x16@2x 32:icon_32x32 64:icon_32x32@2x \
        128:icon_128x128 256:icon_128x128@2x 256:icon_256x256; do
        [ -f "$work/${pair%%:*}.png" ] && cp "$work/${pair%%:*}.png" "$set/${pair#*:}.png"
    done
    [ -f "$set/icon_256x256.png" ] || { warn ".ico icinde 256 piksel PNG yok"; return 1; }
    iconutil -c icns -o "$APP/Contents/Resources/$APP_NAME.icns" "$set" || { warn "iconutil basarisiz"; return 1; }
}
step "simge (.ico -> .icns, cevrimdisi)"
if make_icns; then
    ICON_KEY="    <key>CFBundleIconFile</key>
    <string>$APP_NAME</string>"
    echo "simge: Contents/Resources/$APP_NAME.icns"
else
    warn "simge uretilemedi; paket simgesiz (CFBundleIconFile yok)"
fi

step "Info.plist"
cat > "$APP/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleDevelopmentRegion</key>
    <string>tr</string>
    <key>CFBundleDisplayName</key>
    <string>$APP_NAME</string>
    <key>CFBundleExecutable</key>
    <string>$APP_NAME</string>
    <key>CFBundleIdentifier</key>
    <string>$BUNDLE_ID</string>
    <key>CFBundleInfoDictionaryVersion</key>
    <string>6.0</string>
    <key>CFBundleName</key>
    <string>$APP_NAME</string>
    <key>CFBundlePackageType</key>
    <string>APPL</string>
    <key>CFBundleShortVersionString</key>
    <string>$VERSION</string>
    <key>CFBundleVersion</key>
    <string>$VERSION</string>
$ICON_KEY
    <key>LSApplicationCategoryType</key>
    <string>public.app-category.social-networking</string>
    <key>LSMinimumSystemVersion</key>
    <string>$MIN_MACOS</string>
    <key>NSHighResolutionCapable</key>
    <true/>
    <key>NSMicrophoneUsageDescription</key>
    <string>SefaVoice, görüşmede sesinizi karşı tarafa iletmek ve mikrofon testini yapmak için mikrofonu kullanır. Ses kaydedilmez.</string>
    <key>NSLocalNetworkUsageDescription</key>
    <string>SefaVoice, aynı evdeki ağda kardeşinizin bilgisayarıyla doğrudan görüşebilmek için yerel ağa bağlanır.</string>
</dict>
</plist>
PLIST
plutil -lint "$APP/Contents/Info.plist"
printf 'APPL????' > "$APP/Contents/PkgInfo"
for key in CFBundleIdentifier CFBundleName CFBundleExecutable CFBundleVersion \
    CFBundleShortVersionString LSMinimumSystemVersion NSHighResolutionCapable \
    NSMicrophoneUsageDescription NSLocalNetworkUsageDescription; do
    val="$(plutil -extract "$key" raw -o - "$APP/Contents/Info.plist" 2>/dev/null)" \
        || die "Info.plist anahtari yok: $key"
    echo "  $key = $val"
done

# --- Lisanslar ---------------------------------------------------------------------------
step "lisans bildirimleri"
if command -v cargo-about >/dev/null 2>&1 || cargo about --version >/dev/null 2>&1; then
    about_out="$(cargo about --version 2>/dev/null || true)"
    case "$about_out" in
        *" $ABOUT_VERSION") ;;
        *) die "cargo-about $ABOUT_VERSION gerekli (bulunan: '$about_out'). Kurulum: cargo install --locked --features cli cargo-about@$ABOUT_VERSION" ;;
    esac
    echo "cargo about generate --frozen --fail ($about_out)"
    cargo about generate --frozen --fail \
        -m "$ROOT/crates/sv-app/Cargo.toml" \
        -c "$ROOT/about.toml" \
        -o "$LIC/THIRD-PARTY-LICENSES.html" \
        "$ROOT/packaging/about.hbs"
    for marker in "Xiph.Org" "Brian Smith" "The WebRTC Project Authors" "UBUNTU FONT LICENCE"; do
        grep -qF "$marker" "$LIC/THIRD-PARTY-LICENSES.html" \
            || die "lisans ciktisinda eksik bildirim: '$marker'"
    done
elif [ "${SEFAVOICE_REQUIRE_ABOUT:-0}" = "1" ]; then
    die "cargo-about yok (SEFAVOICE_REQUIRE_ABOUT=1). Kurulum: cargo install --locked --features cli cargo-about@$ABOUT_VERSION"
else
    warn "cargo-about yok: THIRD-PARTY-LICENSES.html URETILMEDI (yerel deneme paketi; dagitmayin)"
fi

# egui'nin gomulu yazi tipleri: cargo-about yalniz genel lisans metnini yazar; yazi
# tiplerinin kendi bildirimleri crate'in fonts/*.txt dosyalarindadir (build-dist.ps1 ile ayni).
meta="$(cargo metadata --format-version 1 --offline --locked --filter-platform "$TRIPLE" \
    --manifest-path "$ROOT/Cargo.toml")" || die "cargo metadata basarisiz"
font_dirs="$(printf '%s' "$meta" | { grep -o '"manifest_path":"[^"]*/epaint_default_fonts-[0-9][^"/]*/Cargo.toml"' \
    || true; } | sed 's/^"manifest_path":"//; s#/Cargo.toml"$##' | sort -u)"
[ "$(printf '%s\n' "$font_dirs" | grep -c .)" -eq 1 ] || die "epaint_default_fonts kaynak dizini tekil bulunamadi"
echo "yazi tipi kaynagi: $(basename "$font_dirs")"
font_text=""
for pair in "Hack-Regular.txt:font-Hack-Regular-LICENSE.txt" \
    "UFL.txt:font-Ubuntu-Light-UFL.txt" \
    "emoji-icon-font-mit-license.txt:font-egui-icons-emoji-icon-font-LICENSE.txt" \
    "egui-icons.txt:font-egui-icons-README.txt"; do
    from="$font_dirs/fonts/${pair%%:*}"
    [ -f "$from" ] || die "yazi tipi bildirimi yok: ${pair%%:*} (egui surumu degisti mi?)"
    cp "$from" "$LIC/${pair#*:}"
    font_text="$font_text$(cat "$from")"
done
for marker in "Source Foundry" "Bitstream" "John Slegers" "UBUNTU FONT LICENCE"; do
    case "$font_text" in *"$marker"*) ;; *) die "yazi tipi bildiriminde eksik: '$marker'" ;; esac
done

cp "$ROOT/LICENSE" "$LIC/SefaVoice-LICENSE.txt"
for f in "$ROOT"/licenses/third-party/*; do
    [ -f "$f" ] && cp "$f" "$LIC/"
done
rust_doc="$(rustc --print sysroot)/share/doc/rust"
if [ -f "$rust_doc/COPYRIGHT-library.html" ]; then
    cp "$rust_doc/COPYRIGHT-library.html" "$LIC/rust-standard-library-COPYRIGHT.html"
else
    found=0
    for n in COPYRIGHT LICENSE-MIT LICENSE-APACHE; do
        if [ -f "$rust_doc/$n" ]; then cp "$rust_doc/$n" "$LIC/rust-$n.txt"; found=$((found + 1)); fi
    done
    [ "$found" -gt 0 ] || die "Rust standart kutuphanesi lisans dosyasi arac zincirinde yok"
    warn "COPYRIGHT-library.html yok; arac zincirinin COPYRIGHT/LICENSE dosyalari kopyalandi"
fi
ls -1 "$LIC"

# --- 3. Ad-hoc imza ----------------------------------------------------------------------
step "codesign --force --sign - (ad-hoc)"
# Paket icerigi tamam olduktan SONRA imzalanir (imza Resources'i da muhurler).
codesign --force --sign - "$APP"
codesign -v --strict --verbose=2 "$APP"
codesign -dv --verbose=2 "$APP" 2>&1 | sed 's/^/  /'

# --- 4. Yerel yol denetimi (fail closed) -------------------------------------------------
step "ikilide yerel yol denetimi"
APP_BIN="$APP/Contents/MacOS/$APP_NAME"
forbidden=("$USER_HOME" "$CARGO_HOME_DIR" "$RUSTUP_HOME_DIR" "$ROOT_DIR" "$TARGET_TRIM")
for v in GITHUB_WORKSPACE RUNNER_TEMP RUNNER_WORKSPACE RUNNER_TOOL_CACHE; do
    [ -n "${!v:-}" ] && forbidden+=("$(trim "${!v}")")
done
user_name="${USER:-$(id -un 2>/dev/null || true)}"
[ -n "$user_name" ] && forbidden+=("/Users/$user_name")
bad=0
checked=0
for s in "${forbidden[@]}"; do
    # Cok kisa ya da kok dizin ("/") anlamsiz eslesme verir: atlanir (adi yazilir).
    if [ "${#s}" -lt 5 ]; then echo "  atlandi (cok kisa): '$s'"; continue; fi
    checked=$((checked + 1))
    # grep eslesmezse 1 doner; pipefail altinda bu "yok" demektir, hata degil.
    n="$({ LC_ALL=C grep -a -i -o -F -- "$s" "$APP_BIN" || true; } | wc -l | tr -d ' ')"
    if [ "$n" -ne 0 ]; then
        echo "  BULUNDU ($n kez): $s"
        { strings -a "$APP_BIN" | LC_ALL=C grep -i -F -- "$s" | head -n 5 | sed 's/^/    > /'; } || true
        bad=$((bad + 1))
    else
        echo "  yok: $s"
    fi
done
[ "$checked" -gt 0 ] || die "denetlenecek yol yok (HOME tanimsiz mi?)"
[ "$bad" -eq 0 ] || die "ikilide $bad yerel yol bulundu (yeniden esleme eksik)"

# --- 5. BENIOKU, SHA256SUMS, tar.gz -------------------------------------------------------
step "BENIOKU, SHA256SUMS, arsiv"
README_NAME="BEN$(printf '\xc4\xb0')OKU.txt"
cp "$SCRIPT_DIR/BENIOKU.txt" "$STAGE/$README_NAME"
# T019: Ingilizce README, BENIOKU'nun yaninda (SHA256SUMS asagida tum dosyalari kapsar).
cp "$SCRIPT_DIR/README.txt" "$STAGE/README.txt"
(
    cd "$STAGE"
    LC_ALL=C find . -type f ! -name SHA256SUMS | LC_ALL=C sort | sed 's#^\./##' | while IFS= read -r f; do
        sha256 "$f"
    done > SHA256SUMS
)
cat "$STAGE/SHA256SUMS"
# COPYFILE_DISABLE: macOS tar'i ._ (AppleDouble) dosyalari eklemesin. Yurutme biti korunur.
(
    cd "$OUT_DIR"
    COPYFILE_DISABLE=1 tar -czf "$TARBALL" "$(basename "$STAGE")"
)
tar -tvzf "$TARBALL" | grep -E "Contents/MacOS/$APP_NAME\$" | grep -q '^-rwx' \
    || die "arsivde yurutme biti yok: Contents/MacOS/$APP_NAME"
echo "arsiv: $TARBALL ($(wc -c < "$TARBALL" | tr -d ' ') bayt)"
sha256 "$TARBALL"
step "TAMAM"
