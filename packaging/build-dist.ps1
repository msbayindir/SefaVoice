# SefaVoice tasinabilir dagitim klasoru (T013-A, ADR-009).
#
# Ne yapar (sirayla; herhangi bir adim basarisizsa durur, cikis kodu != 0):
#   1. `cargo build --release --locked --offline -p sv-app` -- yerel yollar ikiliye girmesin
#      diye --remap-path-prefix (kullanici profili, CARGO_HOME, RUSTUP_HOME, depo koku); C kodu
#      (libopus `__FILE__`, celt_fatal) icin MSVC /pathmap + /d1trimfile (CARGO_HOME, depo koku,
#      kullanici profili). Once kucuk bir cl.exe sinamasi (C-PROBE) bayraklarin `__FILE__`'i
#      gercekten kirpip kirpmadigini loga yazar; derlemeden sonra opusic-sys'in CMake
#      onbellegindeki C bayraklari ve ring'in cl komut satiri loga basilir. Ayri hedef dizini
#      (varsayilan target\dist); C bayraklari degisirse C crate'leri temizlenir (cmake-rs eski
#      CMake onbellegini yeniden yapilandirmaz).
#   2. <OutDir>\SefaVoice\ klasorunu kurar:
#        SefaVoice.exe, BENIOKU (Turkce, BEN-I-OKU.txt), licenses\, SHA256SUMS
#      licenses\: cargo-about ciktisi (about.toml + packaging\about.hbs), egui'nin gomulu yazi
#      tiplerinin telif dosyalari (cargo kaynak onbelleginden, `cargo metadata --offline`),
#      SefaVoice MIT lisansi, Rust standart kutuphanesi telif dosyasi (arac zincirinden),
#      depodaki licenses\third-party\ dosyalari. models\ yok (dagitimda model yok).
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
# Windows PowerShell 5.1 ve PowerShell 7 ile calisacak sekilde yazildi.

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
# Mutlak yollar: .NET [IO.File] cagrilari goreli yolu SURECIN calisma dizinine gore cozer
# (PowerShell'in $PWD'sine gore degil); bu yuzden betik boyunca yalniz mutlak yol kullanilir.
$OutDir = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($OutDir)
$TargetDir = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($TargetDir)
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

# --- C derleyici sinamasi (yalniz tanilama; kapi check-pe.ps1'dir) -------------------------
function Find-ClExe {
    $pf86 = ${env:ProgramFiles(x86)}
    if (-not $pf86) { return $null }
    $vswhere = Join-Path $pf86 'Microsoft Visual Studio\Installer\vswhere.exe'
    if (-not (Test-Path -LiteralPath $vswhere)) { return $null }
    $found = @(& $vswhere -latest -products * -find 'VC\Tools\MSVC\**\bin\Hostx64\x64\cl.exe')
    if ($found.Count -eq 0 -or -not $found[0]) { return $null }
    return [string]$found[0]
}

# Kucuk bir C dosyasini her bayrak kumesiyle derler ve nesne dosyasindaki `__FILE__` degerini
# okur (`SVPROBE<...>` isareti). Sonuc: ad -> @{ Ok = derlendi mi; Trimmed = yasak onekler
# yok mu; File = __FILE__ }. Hicbir sey ag'a gitmez; yalniz $probeRoot altina yazar.
function Invoke-ClProbe([string]$cl, [string]$probeRoot, $variants, [string[]]$mustNotContain) {
    $result = [ordered]@{}
    $srcDir = Join-Path $probeRoot (Join-Path 'src' 'probe')
    New-Item -ItemType Directory -Force -Path $srcDir | Out-Null
    $src = Join-Path $srcDir 'svprobe.c'
    [System.IO.File]::WriteAllText($src, 'const char sv_probe_file[] = "SVPROBE<" __FILE__ ">";' + "`r`n",
        (New-Object System.Text.UTF8Encoding($false)))
    $latin1 = [System.Text.Encoding]::GetEncoding(28591)
    $n = 0
    foreach ($name in $variants.Keys) {
        $n++
        $obj = Join-Path $probeRoot ("p$n.obj")
        if (Test-Path -LiteralPath $obj) { Remove-Item -LiteralPath $obj -Force }
        $flags = @($variants[$name])
        $out = @(& $cl /nologo /c @flags "/Fo$obj" $src 2>&1 | ForEach-Object { "$_" })
        $rc = $LASTEXITCODE
        $r = [pscustomobject]@{ Ok = $false; Trimmed = $false; File = '' }
        if ($rc -ne 0 -or -not (Test-Path -LiteralPath $obj)) {
            Write-Output ("C-PROBE [{0}]: cl.exe BASARISIZ (cikis kodu {1}): {2}" -f $name, $rc, (($out | Where-Object { $_ -ne 'svprobe.c' }) -join ' | '))
            $result[$name] = $r
            continue
        }
        $r.Ok = $true
        $m = [regex]::Match($latin1.GetString([System.IO.File]::ReadAllBytes($obj)), 'SVPROBE<([^>\x00]*)>')
        if (-not $m.Success) {
            Write-Output "C-PROBE [$name]: nesne dosyasinda SVPROBE isareti yok"
            $result[$name] = $r
            continue
        }
        $r.File = $m.Groups[1].Value
        $left = @($mustNotContain | Where-Object {
                $_ -and ($r.File.IndexOf($_, [System.StringComparison]::OrdinalIgnoreCase) -ge 0 -or
                    $r.File.IndexOf($_.Replace('\', '/'), [System.StringComparison]::OrdinalIgnoreCase) -ge 0) })
        $r.Trimmed = ($left.Count -eq 0)
        $verdict = 'KIRPILMADI (yerel onek duruyor)'
        if ($r.Trimmed) { $verdict = 'kirpildi' }
        Write-Output ("C-PROBE [{0}]: bayraklar '{1}' -> __FILE__ = '{2}' -> {3}" -f $name, ($flags -join ' '), $r.File, $verdict)
        $result[$name] = $r
    }
    return $result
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

    # C/C++ kodu (cc ve cmake-rs uzerinden cl.exe; libopus celt_fatal `__FILE__`):
    #  - /pathmap:<CARGO_HOME>=/cargo -- belgeli; onceki CI turunda (run 49058680138) yalniz
    #    bununla libopus `__FILE__` yolu exe'de KALDI (nedeni DOGRULANMADI; C-PROBE gosterir).
    #  - /d1trimfile:<onek>\ ve /d1trimfile:<onek> -- belgelenmemis ama yaygin; `__FILE__`
    #    onekini siler; birden cok verilebilir. Onekler ozelden genele: CARGO_HOME, depo koku,
    #    kullanici profili. Sondaki '\' tirnaklama sorunlarina karsi iki bicim de denenir; dizge
    #    (CARGO_HOME bosluksuzsa) her zaman /pathmap ile biter, '\' ile bitmez.
    # cc, *FLAGS degiskenini bosluklardan boler: bosluk iceren onek atlanir (check-pe yine yakalar).
    # Ikinci savunma hatti: check-pe.ps1 (yasak yol ikilide kalirsa paketleme KIRMIZI). Belgeli
    # tek alternatif (clang-cl -fmacro-prefix-map) derleyici degisikligi gerektirir; secilmedi.
    $usable = @()
    foreach ($p in @(@($cargoHome, $rootTrim, $userHome) | Where-Object { $_ } | Select-Object -Unique)) {
        if ($p.Contains(' ')) { Write-Output "UYARI: '$p' bosluk iceriyor; C kodu icin kirpma atlandi" }
        else { $usable += $p }
    }
    function New-CFlags([bool]$slash, [bool]$bare, [bool]$pathmap) {
        $list = @()
        foreach ($p in $usable) {
            if ($slash) { $list += "/d1trimfile:$p\" }
            if ($bare) { $list += "/d1trimfile:$p" }
        }
        if ($pathmap -and -not $cargoHome.Contains(' ')) { $list += "/pathmap:$cargoHome=/cargo" }
        return , $list
    }
    # Aday bayrak kumeleri (tercih sirasiyla). Sinama varsa: derlenen VE kirpan ilk aday; yoksa
    # derlenen ilk aday; sinama yapilamazsa birincisi.
    $candidates = [ordered]@{
        'aday1: d1trimfile X\ + X + pathmap' = (New-CFlags $true $true $true)
        'aday2: d1trimfile X\ + pathmap'     = (New-CFlags $true $false $true)
        'aday3: d1trimfile X + pathmap'      = (New-CFlags $false $true $true)
        'aday4: yalniz pathmap'              = (New-CFlags $false $false $true)
    }
    $firstKey = @($candidates.Keys)[0]
    $chosenKey = $firstKey

    # Sinama: kucuk bir C dosyasi ayni cl.exe ile derlenir; her mekanizmanin `__FILE__`'e
    # etkisi ve her adayin sonucu loga yazilir. Yalniz tanilama + aday secimi; kapi check-pe'dir.
    $cl = $null
    try { $cl = Find-ClExe } catch { Write-Output "C-PROBE: vswhere hatasi: $($_.Exception.Message)" }
    $probeRoot = Join-Path $TargetDir 'sv-c-probe'
    if (-not $cl) {
        Write-Output "C-PROBE: ATLANDI (cl.exe vswhere ile bulunamadi); '$firstKey' kullanilacak"
    } elseif ($probeRoot.Contains(' ')) {
        Write-Output "C-PROBE: ATLANDI (sinama dizini bosluk iceriyor: $probeRoot); '$firstKey' kullanilacak"
    } else {
        Write-Output "=== C-PROBE: cl.exe = $cl"
        $mechanisms = [ordered]@{
            'kontrol: bayraksiz' = @()
            'yalniz /pathmap'    = @("/pathmap:$probeRoot=/probe")
            'yalniz /d1trimfile:X\' = @("/d1trimfile:$probeRoot\")
            'yalniz /d1trimfile:X'  = @("/d1trimfile:$probeRoot")
        }
        $eap = $ErrorActionPreference
        $ErrorActionPreference = 'Continue'
        try {
            $o1 = @(Invoke-ClProbe $cl $probeRoot $mechanisms @($probeRoot))
            $o1 | Select-Object -SkipLast 1 | ForEach-Object { Write-Output $_ }
            $ctl = $o1[-1]['kontrol: bayraksiz']
            if (-not $ctl.Ok -or $ctl.Trimmed) {
                Write-Output "C-PROBE: kontrol beklenmedik (derlenmedi ya da onek zaten yok); sinama guvenilmez, '$firstKey' kullanilacak"
            } else {
                $o2 = @(Invoke-ClProbe $cl $probeRoot $candidates @($probeRoot, $rootTrim, $userHome, $cargoHome))
                $o2 | Select-Object -SkipLast 1 | ForEach-Object { Write-Output $_ }
                $res = $o2[-1]
                $pick = @($candidates.Keys | Where-Object { $res[$_].Ok -and $res[$_].Trimmed }) | Select-Object -First 1
                if (-not $pick) {
                    $pick = @($candidates.Keys | Where-Object { $res[$_].Ok }) | Select-Object -First 1
                    Write-Output "UYARI: C-PROBE hicbir aday __FILE__'i kirpmadi; check-pe.ps1 buyuk olasilikla KALACAK (ayrinti icin devam ediliyor)"
                }
                if ($pick) { $chosenKey = $pick }
                else { Write-Output "UYARI: C-PROBE hicbir aday derlenmedi; '$firstKey' kullanilacak" }
            }
        } catch {
            Write-Output "C-PROBE: HATA (yok sayildi; '$firstKey' kullanilacak): $($_.Exception.Message)"
        } finally {
            $ErrorActionPreference = $eap
        }
    }
    $cFlagList = @($candidates[$chosenKey])
    $cFlags = $cFlagList -join ' '
    Write-Output "=== C bayrak kumesi: $chosenKey"

    $tripleEnv = $Triple.Replace('-', '_')
    Set-Item -Path ("Env:CFLAGS_" + $tripleEnv) -Value $cFlags
    Set-Item -Path ("Env:CXXFLAGS_" + $tripleEnv) -Value $cFlags
    # cc, cl komut satirlarini build betigi ciktisina ("running: ...") yazsin (tanilama).
    $env:CC_ENABLE_DEBUG_OUTPUT = '1'
    Write-Output "=== CFLAGS_$tripleEnv / CXXFLAGS_$tripleEnv = $cFlags"

    # cmake-rs, CMakeCache.txt varsa yeniden yapilandirmaz (yeni C bayraklari CMake'e ulasmaz)
    # ve cc bayrak degisikliginde opusic-sys'i yeniden derlemeyebilir. Bayraklar damga
    # dosyasindakinden farkliysa (ya da damga yoksa) C derleyen crate'ler temizlenir.
    # C derleyen crate'ler (cargo tree -i cc / -i cmake, Windows hedefi): opusic-sys, ring.
    $stampFile = Join-Path $TargetDir 'sv-dist-cflags.txt'
    $stamp = "cflags=$cFlags"
    $oldStamp = ''
    if (Test-Path -LiteralPath $stampFile) { $oldStamp = [System.IO.File]::ReadAllText($stampFile) }
    if ($oldStamp -cne $stamp) {
        Write-Output "=== C bayraklari onceki dagitim derlemesinden farkli (ya da damga yok): opusic-sys ve ring temizleniyor"
        Invoke-Checked 'cargo' @('clean', '--release', '--offline', '--locked', '-p', 'opusic-sys', '-p', 'ring',
            '--manifest-path', (Join-Path $root 'Cargo.toml'), '--target-dir', $TargetDir)
    }

    Write-Output "=== cargo build --release --locked --offline -p sv-app (remap: profil, CARGO_HOME, RUSTUP_HOME, depo)"
    Invoke-Checked 'cargo' @('build', '--release', '--locked', '--offline', '-p', 'sv-app', '--bin', 'sefavoice',
        '--manifest-path', (Join-Path $root 'Cargo.toml'), '--target-dir', $TargetDir, '--config', $configArg)
    New-Item -ItemType Directory -Force -Path $TargetDir | Out-Null
    [System.IO.File]::WriteAllText($stampFile, $stamp)

    # Tanilama: bayraklar C derleyicisine gercekten ulasti mi? Build betigi dizinleri iki
    # duzende olabilir: eski `build/<crate>-<hash>/{out,output}`, yeni (cargo 1.100)
    # `build/<crate>/<hash>/{out,run/stdout}`; ikisi de aranir.
    Write-Output "=== C bayraklari tanilama (derleme sonrasi)"
    $buildRoot = Join-Path $TargetDir (Join-Path 'release' 'build')
    function Get-CrateBuildFiles([string]$crate, [string[]]$names) {
        $dirs = @(Get-ChildItem -LiteralPath $buildRoot -Directory -ErrorAction SilentlyContinue |
            Where-Object { $_.Name -eq $crate -or $_.Name -like "$crate-*" })
        return , @($dirs | ForEach-Object { Get-ChildItem -LiteralPath $_.FullName -Recurse -File -ErrorAction SilentlyContinue } |
            Where-Object { $names -contains $_.Name } | ForEach-Object { $_.FullName })
    }
    $caches = Get-CrateBuildFiles 'opusic-sys' @('CMakeCache.txt')
    if ($caches.Count -eq 0) { Write-Output "UYARI: opusic-sys CMakeCache.txt bulunamadi ($buildRoot)" }
    foreach ($c in $caches) {
        Write-Output "--- $c"
        $lines = @(Select-String -LiteralPath $c -Pattern '^(CMAKE_GENERATOR|CMAKE_C_COMPILER|CMAKE_C_FLAGS|CMAKE_C_FLAGS_RELEASE|CMAKE_CXX_FLAGS|CMAKE_CXX_FLAGS_RELEASE|CMAKE_BUILD_TYPE)(:[A-Z]+)?=' |
            ForEach-Object { $_.Line })
        $lines | ForEach-Object { Write-Output "  $_" }
        $cf = @($lines | Where-Object { $_ -like 'CMAKE_C_FLAGS:*' -or $_ -like 'CMAKE_C_FLAGS=*' })
        if ($cf.Count -gt 0 -and $cf[0].Contains('/d1trimfile:')) { Write-Output "  TAMAM: CMAKE_C_FLAGS /d1trimfile iceriyor" }
        else { Write-Output "  UYARI: CMAKE_C_FLAGS /d1trimfile ICERMIYOR" }
    }
    foreach ($crate in @('ring', 'opusic-sys')) {
        $outs = Get-CrateBuildFiles $crate @('output', 'stdout')
        if ($outs.Count -eq 0) { Write-Output "UYARI: $crate build betigi ciktisi bulunamadi" }
        foreach ($o in $outs) {
            $all = @(Get-Content -LiteralPath $o)
            $withTrim = @($all | Where-Object { $_.Contains('/d1trimfile:') -or $_.Contains('-d1trimfile:') })
            # cc (CC_ENABLE_DEBUG_OUTPUT=1): 'running: "<cl.exe>" ... "-c" ...' satirlari.
            $runLines = @($all | Where-Object { $_.StartsWith('running: ') })
            $compileLines = @($runLines | Where-Object { $_ -match '"[-/]c"' })
            $compileTrim = @($compileLines | Where-Object { $_.Contains('d1trimfile:') })
            Write-Output ("--- {0}: {1} satir; derleme komutu {2} (/d1trimfile iceren {3}); /d1trimfile iceren tum satirlar {4}" -f
                $o, $all.Count, $compileLines.Count, $compileTrim.Count, $withTrim.Count)
            $sample = @($compileTrim + $withTrim + $compileLines + $runLines) | Select-Object -First 1
            if ($sample) {
                if ($sample.Length -gt 700) { $sample = $sample.Substring(0, 700) + ' ...' }
                Write-Output "  ornek: $sample"
            }
        }
    }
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
    @('epaint_default_fonts lisans ifadesi: Ubuntu-font-1.0', 'UBUNTU FONT LICENCE')
)
foreach ($m in $markers) {
    if (-not $html.Contains($m[1])) { throw "lisans ciktisinda eksik bildirim: $($m[0]) ('$($m[1])')" }
}

# egui'nin gomulu yazi tipleri (epaint_default_fonts): cargo-about yalniz genel lisans metnini
# yazar; yazi tiplerinin KENDI telif bildirimleri crate'in fonts/*.txt dosyalarindadir. Bunlar
# cargo kaynak onbelleginden (cargo metadata --offline --locked ile bulunur) kopyalanir.
# Gercekten ikiliye giren yazi tipleri (eframe "default_fonts", epaint_default_fonts
# "monochrome_emoji_fonts" KAPALI): Hack-Regular (Source Foundry MIT + Bitstream Vera +
# DejaVu), Ubuntu-Light (Ubuntu Font Licence), egui-icons (emoji-icon-font alt kumesi,
# John Slegers MIT). NotoEmoji ve tam emoji-icon-font DAGITILMAZ; bildirimleri kopyalanmaz.
Write-Output "=== egui yazi tipi bildirimleri (cargo metadata --offline --locked)"
$metaJson = (& cargo metadata --format-version 1 --offline --locked --filter-platform $Triple `
        --manifest-path (Join-Path $root 'Cargo.toml') | Out-String)
if ($LASTEXITCODE -ne 0) { throw "cargo metadata cikis kodu $LASTEXITCODE" }
$fontDirs = @()
foreach ($mm in [regex]::Matches($metaJson, '"manifest_path":"((?:[^"\\]|\\.)*)"')) {
    $mp = $mm.Groups[1].Value.Replace('\\', '\')
    if ($mp -match '[\\/]epaint_default_fonts-[0-9][^\\/]*[\\/]Cargo\.toml$') { $fontDirs += (Split-Path -Parent $mp) }
}
$fontDirs = @($fontDirs | Select-Object -Unique)
if ($fontDirs.Count -ne 1) { throw "epaint_default_fonts kaynak dizini tekil bulunamadi (bulunan: $($fontDirs.Count))" }
$fontSrc = Join-Path $fontDirs[0] 'fonts'
Write-Output "kaynak: $(Split-Path -Leaf $fontDirs[0])"
$fontNotices = [ordered]@{
    'Hack-Regular.txt'                = 'font-Hack-Regular-LICENSE.txt'
    'UFL.txt'                         = 'font-Ubuntu-Light-UFL.txt'
    'emoji-icon-font-mit-license.txt' = 'font-egui-icons-emoji-icon-font-LICENSE.txt'
    'egui-icons.txt'                  = 'font-egui-icons-README.txt'
}
$fontText = ''
foreach ($k in $fontNotices.Keys) {
    $from = Join-Path $fontSrc $k
    if (-not (Test-Path -LiteralPath $from)) { throw "yazi tipi bildirimi yok: $from (egui surumu degisti mi?)" }
    $to = Join-Path $lic $fontNotices[$k]
    Copy-Item -LiteralPath $from -Destination $to
    $fontText += [System.IO.File]::ReadAllText($to)
}
$fontMarkers = @(
    @('Hack: Source Foundry (MIT)', 'Source Foundry'),
    @('Hack: Bitstream Vera', 'Bitstream'),
    @('egui-icons / emoji-icon-font (MIT)', 'John Slegers'),
    @('Ubuntu-Light', 'UBUNTU FONT LICENCE')
)
foreach ($m in $fontMarkers) {
    if (-not $fontText.Contains($m[1])) { throw "yazi tipi bildiriminde eksik: $($m[0]) ('$($m[1])')" }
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
