# SefaVoice tasinabilir dagitim klasoru (T013-A, ADR-009).
#
# Ne yapar (sirayla; herhangi bir adim basarisizsa durur, cikis kodu != 0):
#   1. `cargo build --release --locked --offline -p sv-app` -- yerel yollar ikiliye girmesin
#      diye --remap-path-prefix (kullanici profili, CARGO_HOME, RUSTUP_HOME, depo koku) ve
#      C kodu icin /pathmap (CARGO_HOME) ile; ayri hedef dizini (varsayilan target\dist).
#   2. <OutDir>\SefaVoice\ klasorunu kurar:
#        SefaVoice.exe, BENIOKU (Turkce, BEN-I-OKU.txt), licenses\, SHA256SUMS
#      licenses\: cargo-about ciktisi (about.toml + packaging\about.hbs), SefaVoice MIT
#      lisansi, Rust standart kutuphanesi telif dosyasi (arac zincirinden), depodaki
#      licenses\third-party\ dosyalari. models\ yok (dagitimda model yok).
#   3. packaging\check-pe.ps1: DependentLoadFlags 0x800, gomulu manifest (asInvoker,
#      PerMonitorV2, Windows 10/11), simge, ve ikilide yerel yol olmadigi.
#
# AG ERISIMI YOK: cargo --offline/--frozen ile calisir; rustup'in eksik arac zincirini
# indirmesi RUSTUP_AUTO_INSTALL=0 ile kapatilir. Onkosullar (bu betik KURMAZ):
#   - `cargo fetch --locked` daha once calismis olmali;
#   - cargo-about 0.9.3: `cargo install --locked --features cli cargo-about@0.9.3`.
#
# Kullanim (depo kokunden):  pwsh -File packaging\build-dist.ps1 [-OutDir dist] [-SkipBuild]
# Not: bu dosya bilerek yalniz ASCII'dir (Windows PowerShell 5.1 BOM'suz dosyayi ANSI okur).

[CmdletBinding()]
param(
    [string]$OutDir = '',
    [string]$TargetDir = '',
    [switch]$SkipBuild
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

$AboutVersion = '0.9.3'
$Triple = 'x86_64-pc-windows-msvc'
$root = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot '..')).Path
if (-not $OutDir) { $OutDir = Join-Path $root 'dist' }
if (-not $TargetDir) { $TargetDir = Join-Path $root (Join-Path 'target' 'dist') }
$env:RUSTUP_AUTO_INSTALL = '0'

function Invoke-Checked([string]$exe, [string[]]$argv) {
    & $exe @argv
    if ($LASTEXITCODE -ne 0) { throw "$exe cikis kodu $LASTEXITCODE" }
}

function Get-Dir([string]$value, [string]$fallback) {
    if ($value) { return $value.TrimEnd('\', '/') }
    return $fallback
}

# --- Yerel yollar --------------------------------------------------------------------------
$userHome = Get-Dir $env:USERPROFILE ([Environment]::GetFolderPath('UserProfile'))
$cargoHome = Get-Dir $env:CARGO_HOME (Join-Path $userHome '.cargo')
$rustupHome = Get-Dir $env:RUSTUP_HOME (Join-Path $userHome '.rustup')
$rootTrim = $root.TrimEnd('\', '/')
foreach ($p in @($userHome, $cargoHome, $rustupHome, $rootTrim)) {
    if ($p.Contains("'")) { throw "yol tek tirnak iceriyor, TOML dizgesine konamaz: $p" }
}

# --- 1. Derleme ----------------------------------------------------------------------------
if (-not $SkipBuild) {
    if ($env:RUSTFLAGS -or $env:CARGO_ENCODED_RUSTFLAGS) {
        throw "RUSTFLAGS/CARGO_ENCODED_RUSTFLAGS tanimli: .cargo/config.toml'deki +crt-static'i ezer; kaldirin"
    }
    # rustc: birden cok eslesmede SONUNCU kazanir -> genelden ozele.
    $remap = @(
        "--remap-path-prefix=$userHome=/home",
        "--remap-path-prefix=$rustupHome=/rustup",
        "--remap-path-prefix=$cargoHome=/cargo",
        "--remap-path-prefix=$rootTrim=/sefavoice"
    )
    $toml = ($remap | ForEach-Object { "'$_'" }) -join ', '
    # --config dizileri .cargo/config.toml dizisine EKLENIR (+crt-static korunur).
    $configArg = "target.$Triple.rustflags=[$toml]"
    # C kodu (libopus celt_fatal __FILE__): MSVC /pathmap. Bosluklu yol cc tarafindan
    # bolunur; o durumda atlanir ve check-pe yine yakalar.
    if (-not $cargoHome.Contains(' ')) {
        Set-Item -Path ("Env:CFLAGS_" + $Triple.Replace('-', '_')) -Value "/pathmap:$cargoHome=/cargo"
    } else {
        Write-Output "UYARI: CARGO_HOME bosluk iceriyor; C kodu icin /pathmap atlandi"
    }
    Write-Output "=== cargo build --release --locked --offline -p sv-app (remap: profil, CARGO_HOME, RUSTUP_HOME, depo)"
    Invoke-Checked 'cargo' @('build', '--release', '--locked', '--offline', '-p', 'sv-app', '--bin', 'sefavoice',
        '--manifest-path', (Join-Path $root 'Cargo.toml'), '--target-dir', $TargetDir, '--config', $configArg)
}
$builtExe = Join-Path $TargetDir (Join-Path 'release' 'sefavoice.exe')
if (-not (Test-Path -LiteralPath $builtExe)) { throw "derlenmis exe yok: $builtExe" }

# --- 2. Klasor -----------------------------------------------------------------------------
$dist = Join-Path $OutDir 'SefaVoice'
if (Test-Path -LiteralPath $dist) { Remove-Item -LiteralPath $dist -Recurse -Force }
$lic = Join-Path $dist 'licenses'
New-Item -ItemType Directory -Path $lic -Force | Out-Null
Copy-Item -LiteralPath $builtExe -Destination (Join-Path $dist 'SefaVoice.exe')

# cargo-about (surum sabit; betik kurmaz).
$aboutOut = (& cargo about --version | Out-String).Trim()
if ($LASTEXITCODE -ne 0 -or $aboutOut -notmatch ([regex]::Escape($AboutVersion) + '$')) {
    throw "cargo-about $AboutVersion gerekli (bulunan: '$aboutOut'). Kurulum: cargo install --locked --features cli cargo-about@$AboutVersion"
}
$thirdParty = Join-Path $lic 'THIRD-PARTY-LICENSES.html'
Write-Output "=== cargo about generate --frozen --fail ($aboutOut)"
Invoke-Checked 'cargo' @('about', 'generate', '--frozen', '--fail',
    '-m', (Join-Path $root (Join-Path 'crates' (Join-Path 'sv-app' 'Cargo.toml'))),
    '-c', (Join-Path $root 'about.toml'),
    '-o', $thirdParty,
    (Join-Path $root (Join-Path 'packaging' 'about.hbs')))
# Ikiliye derlenen C kodunun bildirimleri cikti icinde olmali (cargo-about derin tarama).
$html = [System.IO.File]::ReadAllText($thirdParty)
$markers = @(
    @('libopus (opusic-sys)', 'Xiph.Org'),
    @('ring / BoringSSL', 'Brian Smith'),
    @('sonora / WebRTC', 'The WebRTC Project Authors'),
    @('egui yazi tipi: Ubuntu', 'UBUNTU FONT LICENCE'),
    @('egui yazi tipi: OFL', 'SIL Open Font License')
)
foreach ($m in $markers) {
    if (-not $html.Contains($m[1])) { throw "lisans ciktisinda eksik bildirim: $($m[0]) ('$($m[1])')" }
}

Copy-Item -LiteralPath (Join-Path $root 'LICENSE') -Destination (Join-Path $lic 'SefaVoice-LICENSE.txt')
Get-ChildItem -LiteralPath (Join-Path $root (Join-Path 'licenses' 'third-party')) -File |
    ForEach-Object { Copy-Item -LiteralPath $_.FullName -Destination (Join-Path $lic $_.Name) }

# Rust standart kutuphanesi (statik bagli): sabit arac zincirinin kendi telif dosyasi.
$sysroot = (& rustc --print sysroot | Out-String).Trim()
if ($LASTEXITCODE -ne 0 -or -not $sysroot) { throw "rustc --print sysroot basarisiz" }
$rustDoc = Join-Path $sysroot (Join-Path 'share' (Join-Path 'doc' 'rust'))
$stdCopyright = Join-Path $rustDoc 'COPYRIGHT-library.html'
if (Test-Path -LiteralPath $stdCopyright) {
    Copy-Item -LiteralPath $stdCopyright -Destination (Join-Path $lic 'rust-standard-library-COPYRIGHT.html')
} else {
    $found = 0
    foreach ($n in @('COPYRIGHT', 'LICENSE-MIT', 'LICENSE-APACHE')) {
        $f = Join-Path $rustDoc $n
        if (Test-Path -LiteralPath $f) { Copy-Item -LiteralPath $f -Destination (Join-Path $lic "rust-$n.txt"); $found++ }
    }
    if ($found -eq 0) { throw "Rust standart kutuphanesi lisans dosyasi arac zincirinde yok ($rustDoc)" }
    Write-Output "UYARI: COPYRIGHT-library.html yok; arac zincirinin COPYRIGHT/LICENSE dosyalari kopyalandi"
}

$readmeName = 'BEN' + [char]0x0130 + 'OKU.txt'
Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'BENIOKU.txt') -Destination (Join-Path $dist $readmeName)

if (Test-Path -LiteralPath (Join-Path $dist 'models')) { throw "dagitimda models\ olmamali" }

# --- SHA256SUMS (sha256sum -c ile uyumlu: '<onaltilik>  <goreli/yol>') ---------------------
$sumsPath = Join-Path $dist 'SHA256SUMS'
$distFull = (Resolve-Path -LiteralPath $dist).Path.TrimEnd('\', '/')
$lines = Get-ChildItem -LiteralPath $distFull -Recurse -File |
    Where-Object { $_.FullName -ne $sumsPath } |
    ForEach-Object {
        $rel = $_.FullName.Substring($distFull.Length + 1).Replace('\', '/')
        $h = (Get-FileHash -LiteralPath $_.FullName -Algorithm SHA256).Hash.ToLowerInvariant()
        [pscustomobject]@{ Rel = $rel; Line = "$h  $rel" }
    } |
    Sort-Object -Property Rel -CaseSensitive |
    ForEach-Object { $_.Line }
[System.IO.File]::WriteAllText($sumsPath, (($lines -join "`n") + "`n"), (New-Object System.Text.UTF8Encoding($false)))

# --- 3. PE denetimi ------------------------------------------------------------------------
$forbidden = @($userHome, $cargoHome, $rustupHome, $rootTrim, $env:GITHUB_WORKSPACE, $env:RUNNER_TEMP,
    $env:RUNNER_WORKSPACE, $env:RUNNER_TOOL_CACHE)
if ($env:USERNAME) { $forbidden += "Users\$($env:USERNAME)" }
$forbidden = @($forbidden | Where-Object { $_ } | ForEach-Object { $_.TrimEnd('\', '/') } | Select-Object -Unique)
$distExe = Join-Path $dist 'SefaVoice.exe'
& (Join-Path $PSScriptRoot 'check-pe.ps1') -Exe $distExe -Forbidden $forbidden
if ($LASTEXITCODE -ne 0) { throw "check-pe.ps1 basarisiz" }

# --- Ozet ----------------------------------------------------------------------------------
Write-Output "=== dagitim klasoru: $dist"
Get-ChildItem -LiteralPath $distFull -Recurse -File | ForEach-Object {
    "{0,12}  {1}" -f $_.Length, $_.FullName.Substring($distFull.Length + 1)
}
Write-Output "=== SHA256SUMS"
Get-Content -LiteralPath $sumsPath -Encoding UTF8
