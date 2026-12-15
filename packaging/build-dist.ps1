# SefaVoice tasinabilir dagitim klasoru (T013-A, ADR-009).
#
# Ne yapar (sirayla; herhangi bir adim basarisizsa durur, cikis kodu != 0):
#   1. `cargo build --release --locked --offline -p sv-app` -- yerel yollar ikiliye girmesin
#      diye --remap-path-prefix (kullanici profili, CARGO_HOME, RUSTUP_HOME, depo koku); C kodu
#      (libopus `__FILE__`, celt_fatal) icin MSVC /d1trimfile (CARGO_HOME, depo koku,
#      kullanici profili). Once kucuk bir cl.exe sinamasi (C-PROBE) bayraklarin `__FILE__`'i
#      gercekten kirpip kirpmadigini loga yazar; derlemeden sonra opusic-sys'in CMake
#      onbellegindeki C bayraklari ve ring'in cl komut satiri loga basilir. Ayri hedef dizini
#      (varsayilan target\dist); C bayraklari degisirse C crate'leri temizlenir (cmake-rs eski
#      CMake onbellegini yeniden yapilandirmaz).
#   2. <OutDir>\SefaVoice\ klasorunu kurar:
#        SefaVoice.exe, BENIOKU (Turkce, BEN-I-OKU.txt), README.txt (Ingilizce), licenses\,
#        SHA256SUMS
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
# Kullanim (depo kokunden):  pwsh -File packaging\build-dist.ps1 [-OutDir dist] [-TargetDir <dizin>] [-SkipBuild]
#   -TargetDir: cargo hedef dizini (varsayilan target\dist). Depo/profil/CARGO_HOME disindaysa
#   o yol da yeniden eslenir, C icin kirpilir ve ikilide yasaklanir (T013-D11).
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

# $child, $parent'in kendisi ya da altinda mi (buyuk/kucuk harf duyarsiz, '\' ve '/').
function Test-Under([string]$child, [string]$parent) {
    $c = $child.TrimEnd('\', '/')
    $p = $parent.TrimEnd('\', '/')
    if (-not $p) { return $false }
    if ($c.Equals($p, [System.StringComparison]::OrdinalIgnoreCase)) { return $true }
    return ($c.StartsWith($p + '\', [System.StringComparison]::OrdinalIgnoreCase) -or
        $c.StartsWith($p + '/', [System.StringComparison]::OrdinalIgnoreCase))
}

# --- Yerel yollar --------------------------------------------------------------------------
$userHome = Get-Dir $env:USERPROFILE ([Environment]::GetFolderPath('UserProfile'))
$cargoHome = Get-Dir $env:CARGO_HOME (Join-Path $userHome '.cargo')
$rustupHome = Get-Dir $env:RUSTUP_HOME (Join-Path $userHome '.rustup')
$rootTrim = $root.TrimEnd('\', '/')
$targetTrim = $TargetDir.TrimEnd('\', '/')
# T013-D11: ozel bir -TargetDir (depo, kullanici profili ve CARGO_HOME disinda) de yerel bir
# yoldur: Rust yeniden eslemesine ve C kirpma oneklerine eklenir (yasak listede her zaman var).
# Varsayilan (depo\target\dist) depo kokunun altinda oldugundan bayraklar degismez.
$targetExtra = $true
foreach ($p in @($userHome, $cargoHome, $rustupHome, $rootTrim)) {
    if ($p -and (Test-Under $targetTrim $p)) { $targetExtra = $false }
}
$tomlPaths = @($userHome, $cargoHome, $rustupHome, $rootTrim)
if ($targetExtra) { $tomlPaths += $targetTrim }
foreach ($p in $tomlPaths) {
    if ($p.Contains("'")) { throw "yol tek tirnak iceriyor, TOML dizgesine konamaz: $p" }
}

# --- C derleyici sinamasi (yalniz tanilama; kapi check-pe.ps1'dir) -------------------------
# cc-rs (find-msvc-tools) ile ayni secim: VS kurulumu (vswhere -latest, VC araclari olan),
# arac takimi surumu $env:VCToolsVersion, yoksa VC\Auxiliary\Build\
# Microsoft.VCToolsVersion.default.txt, yoksa en yuksek VC\Tools\MSVC\<surum>. Secim loglanir;
# derlemenin gercekte kullandigi cl.exe derleme sonrasi tanilamada ayrica yazilir.
function Find-ClExe {
    $pf86 = ${env:ProgramFiles(x86)}
    if (-not $pf86) { return $null }
    $vswhere = Join-Path $pf86 'Microsoft Visual Studio\Installer\vswhere.exe'
    if (-not (Test-Path -LiteralPath $vswhere)) { return $null }
    $inst = @(& $vswhere -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath) |
        Where-Object { $_ } | Select-Object -First 1
    if (-not $inst) { Write-Host "C-PROBE: vswhere VC araclari olan kurulum bulamadi"; return $null }
    $msvc = Join-Path $inst 'VC\Tools\MSVC'
    $ver = $null
    $how = ''
    if ($env:VCToolsVersion) { $ver = $env:VCToolsVersion.Trim().TrimEnd('\'); $how = 'VCToolsVersion ortam degiskeni' }
    else {
        $def = Join-Path $inst 'VC\Auxiliary\Build\Microsoft.VCToolsVersion.default.txt'
        if (Test-Path -LiteralPath $def) { $ver = ([System.IO.File]::ReadAllText($def)).Trim(); $how = 'Microsoft.VCToolsVersion.default.txt' }
    }
    if (-not $ver -or -not (Test-Path -LiteralPath (Join-Path $msvc $ver))) {
        $dirs = @(Get-ChildItem -LiteralPath $msvc -Directory -ErrorAction SilentlyContinue |
            Where-Object { $_.Name -match '^\d+(\.\d+)*$' } |
            Sort-Object -Property @{ Expression = { [version]$_.Name } } -Descending)
        if ($dirs.Count -eq 0) { return $null }
        $ver = $dirs[0].Name
        $how = 'en yuksek surum dizini'
    }
    $cl = Join-Path $msvc (Join-Path $ver 'bin\Hostx64\x64\cl.exe')
    if (-not (Test-Path -LiteralPath $cl)) { Write-Host "C-PROBE: $cl yok"; return $null }
    Write-Host "C-PROBE: VS kurulumu $inst; arac takimi $ver ($how)"
    return $cl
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

# Reparse point (junction, sembolik bag, OneDrive yer tutucusu vb.) mi.
function Test-Reparse($item) {
    return (($item.Attributes -band [System.IO.FileAttributes]::ReparsePoint) -ne 0)
}

# Eski surumun hedef dizinine biraktigi sinama dizini (sv-c-probe) yalniz sinamanin kendi
# dosyalarini mi iceriyor: 'src\probe\svprobe.c' ve 'p<N>.obj'. Hicbiri reparse point olamaz.
# Uygunsa $null, degilse nedenini (yol icermez) dondurur. Adlar buyuk/kucuk harf DUYARLI.
function Get-ProbeDirProblem($dir) {
    if (-not $dir.PSIsContainer) { return 'dizin degil' }
    if (Test-Reparse $dir) { return 'reparse point' }
    foreach ($e in @(Get-ChildItem -LiteralPath $dir.FullName -Force)) {
        if (Test-Reparse $e) { return "reparse point: $($e.Name)" }
        if ($e.PSIsContainer) {
            if ($e.Name -cne 'src') { return "beklenmeyen dizin: $($e.Name)" }
            foreach ($s in @(Get-ChildItem -LiteralPath $e.FullName -Force)) {
                if (Test-Reparse $s) { return "reparse point: src\$($s.Name)" }
                if (-not $s.PSIsContainer -or $s.Name -cne 'probe') { return "beklenmeyen oge: src\$($s.Name)" }
                foreach ($f in @(Get-ChildItem -LiteralPath $s.FullName -Force)) {
                    if (Test-Reparse $f) { return "reparse point: src\probe\$($f.Name)" }
                    if ($f.PSIsContainer -or $f.Name -cne 'svprobe.c') { return "beklenmeyen oge: src\probe\$($f.Name)" }
                }
            }
        } elseif ($e.Name -cnotmatch '^p[0-9]{1,2}\.obj$') {
            return "beklenmeyen dosya: $($e.Name)"
        }
    }
    return $null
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
    # Ozel hedef dizini digerlerinin altinda degil (ayri agac): siralama onemsiz.
    if ($targetExtra) {
        $remap += "--remap-path-prefix=$targetTrim=/target"
        Write-Output "=== ozel hedef dizini ($targetTrim) depo/profil/CARGO_HOME disinda: yeniden esleme ve C kirpmaya eklendi"
    }
    $toml = ($remap | ForEach-Object { "'$_'" }) -join ', '
    # --config dizileri .cargo/config.toml dizisine EKLENIR (+crt-static korunur).
    $configArg = "target.$Triple.rustflags=[$toml]"

    # C/C++ kodu (cc ve cmake-rs uzerinden cl.exe; libopus celt_fatal `__FILE__`):
    #  - /pathmap:<CARGO_HOME>=/cargo -- belgeli; CI'da (run 49058680138, 49062795312 C-PROBE)
    #    `__FILE__`'i KIRPMADI; artik verilmez (sinamada yalniz bilgi olarak denenir).
    #  - /d1trimfile:<onek> -- belgelenmemis ama yaygin; `__FILE__` onekini siler; birden cok
    #    verilebilir. Onekler ozelden genele: CARGO_HOME, depo koku, kullanici profili.
    # cc, *FLAGS degiskenini bosluklardan boler: bosluk iceren onek atlanir (check-pe yine yakalar).
    # Ikinci savunma hatti: check-pe.ps1 (yasak yol ikilide kalirsa paketleme KIRMIZI). Belgeli
    # tek alternatif (clang-cl -fmacro-prefix-map) derleyici degisikligi gerektirir; secilmedi.
    $usable = @()
    $trimList = @($cargoHome, $rootTrim, $userHome)
    if ($targetExtra) { $trimList += $targetTrim }
    foreach ($p in @($trimList | Where-Object { $_ } | Select-Object -Unique)) {
        if ($p.Contains(' ')) { Write-Output "UYARI: '$p' bosluk iceriyor; C kodu icin kirpma atlandi" }
        else { $usable += $p }
    }
    # Derlemede YALNIZ sonda '\' OLMAYAN bicim kullanilir (karar, T013-A duzeltme 2):
    # '/d1trimfile:C:\...\.cargo\ ' gibi '\'+bosluk, CMake'in VS uretecinde/MSBuild'de bir
    # sonraki bayragi yutabilir (tirnaklama kurallari; Windows'ta sinanamadi). '\'siz bicim CI'da
    # (run 49062795312, cl 14.29) `__FILE__`'i '\src\...' yapti: bastaki '\' kalir, yerel onek
    # kalmaz; check-pe icin yeterli. /pathmap `__FILE__`'i kirpmadigi (ayni run) icin cikarildi.
    $bareFlags = @($usable | ForEach-Object { "/d1trimfile:$_" })
    # Aday bayrak kumeleri (tercih sirasiyla). Sinama varsa: derlenen VE kirpan ilk aday; yoksa
    # derlenen ilk aday; sinama yapilamazsa birincisi.
    $candidates = [ordered]@{
        'aday1: d1trimfile (sonda \ yok)' = $bareFlags
        'aday2: C bayragi yok'            = @()
    }
    $firstKey = @($candidates.Keys)[0]
    $chosenKey = $firstKey

    # Sinama: kucuk bir C dosyasi ayni cl.exe ile derlenir; her mekanizmanin `__FILE__`'e
    # etkisi ve her adayin sonucu loga yazilir. Yalniz tanilama + aday secimi; kapi check-pe'dir.
    $cl = $null
    try { $cl = Find-ClExe } catch { Write-Output "C-PROBE: vswhere hatasi: $($_.Exception.Message)" }
    # Sinama dizini cargo'nun hedef dizininin ICINDE OLMAMALI: cargo, CACHEDIR.TAG'siz var olan
    # bir dizini temizlemeyi reddeder ve sonradan olusturdugu dizine etiket koymaz. Tercih:
    # zaten var olan <depo>\target altinda (depo koku kirpilan onekler arasinda, sonuc
    # anlamli); o yoksa gecici dizin (kullanici profili altindaysa yine anlamli).
    # T013-D12: -TargetDir depo\target'i (ya da sinama dizinini) kapsiyorsa gecici dizine
    # gecilir; o da hedef dizini icindeyse sinama atlanir (hata degil; kapi check-pe'dir).
    $repoTarget = Join-Path $rootTrim 'target'
    $tempProbe = Join-Path ([System.IO.Path]::GetTempPath().TrimEnd('\', '/')) 'sv-c-probe'
    $probeRoot = $tempProbe
    if (Test-Path -LiteralPath $repoTarget -PathType Container) { $probeRoot = Join-Path $repoTarget 'sv-c-probe' }
    if (Test-Under $probeRoot $targetTrim) {
        Write-Output "C-PROBE: $probeRoot hedef dizini ($targetTrim) icinde kalirdi; gecici dizin deneniyor"
        $probeRoot = $tempProbe
    }
    $probeInTarget = Test-Under $probeRoot $targetTrim
    Write-Output "C-PROBE: sinama dizini $probeRoot"
    # Aday sinamasi yalniz sinama dosyasi kirpilan oneklerden birinin altindaysa anlamlidir
    # (ornegin gecici dizin 8.3 kisa adla 'C:\Users\RUNNER~1\...' gelebilir).
    $probeUnderTrim = @($usable | Where-Object {
            $probeRoot.StartsWith($_ + [System.IO.Path]::DirectorySeparatorChar, [System.StringComparison]::OrdinalIgnoreCase) -or
            $probeRoot.StartsWith($_ + '/', [System.StringComparison]::OrdinalIgnoreCase) }).Count -gt 0
    if (-not $cl) {
        Write-Output "C-PROBE: ATLANDI (cl.exe vswhere ile bulunamadi); '$firstKey' kullanilacak"
    } elseif ($probeInTarget) {
        Write-Output "C-PROBE: ATLANDI (gecici sinama dizini de hedef dizini icinde: $probeRoot); '$firstKey' kullanilacak"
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
            } elseif (-not $probeUnderTrim) {
                Write-Output "C-PROBE: sinama dizini kirpilan oneklerin altinda degil; aday sinamasi atlandi, '$firstKey' kullanilacak"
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
    foreach ($v in @("CFLAGS_$tripleEnv", "CXXFLAGS_$tripleEnv")) {
        if ($cFlags) { Set-Item -Path "Env:$v" -Value $cFlags }
        else { Remove-Item -Path "Env:$v" -ErrorAction SilentlyContinue }
    }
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
    # cargo 1.100: CACHEDIR.TAG'siz bir dizini `cargo clean` reddeder (cikis 101) ve var olan
    # bir dizine etiketi sonradan koymaz. Etiket asla elle yazilmaz/silinmez.
    $cacheTag = Join-Path $TargetDir 'CACHEDIR.TAG'
    if (Test-Path -LiteralPath $cacheTag) {
        if ($oldStamp -cne $stamp) {
            Write-Output "=== C bayraklari onceki dagitim derlemesinden farkli (ya da damga yok): opusic-sys ve ring temizleniyor"
            Invoke-Checked 'cargo' @('clean', '--release', '--offline', '--locked', '-p', 'opusic-sys', '-p', 'ring',
                '--manifest-path', (Join-Path $root 'Cargo.toml'), '--target-dir', $TargetDir)
        } else {
            Write-Output "=== C bayraklari onceki dagitim derlemesiyle ayni; temizlik gerekmez"
        }
    } elseif (-not (Test-Path -LiteralPath $TargetDir)) {
        Write-Output "=== hedef dizini yok ($TargetDir): ilk derleme, temizlik gerekmez"
    } else {
        # Var ama cargo dizini degil. Yalniz GERCEK bir dizinse (dosya, junction ya da sembolik
        # bag degil) ve bossa ya da yalniz onceki surumun kendi sinama dizinini (sv-c-probe;
        # adi buyuk/kucuk harf DUYARLI, icinde yalniz sinamanin kendi dosyalari) iceriyorsa
        # kaldirilir; cargo onu etiketiyle yeniden olusturur (T013-D10). Aksi halde dokunulmaz.
        $refuse = "C crate'leri temizlenemez; dizini kendiniz silin ya da baska bir -TargetDir verin"
        $td = Get-Item -LiteralPath $TargetDir -Force
        if (-not $td.PSIsContainer) {
            throw "hedef dizini yolu bir dosya, dizin degil: $TargetDir. $refuse"
        }
        if (Test-Reparse $td) {
            throw "hedef dizini bir junction/sembolik bag (reparse point): $TargetDir. Kaldirilmaz; $refuse"
        }
        $items = @(Get-ChildItem -LiteralPath $TargetDir -Force)
        $foreign = @($items | Where-Object { $_.Name -cne 'sv-c-probe' })
        if ($foreign.Count -gt 0) {
            throw ("hedef dizini var ama cargo dizini degil (CACHEDIR.TAG yok): $TargetDir " +
                "(icerik: $(($foreign | ForEach-Object { $_.Name }) -join ', ')). $refuse")
        }
        foreach ($it in $items) {
            $why = Get-ProbeDirProblem $it
            if ($why) {
                throw ("hedef dizini CACHEDIR.TAG'siz ve icindeki sv-c-probe sinamanin kendi dizinine benzemiyor ($why): " +
                    "$TargetDir. $refuse")
            }
        }
        Write-Output "=== hedef dizini CACHEDIR.TAG'siz; bos ya da yalniz eski sinama dizinini iceriyor: kaldiriliyor ($TargetDir)"
        Remove-Item -LiteralPath $TargetDir -Recurse -Force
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
    # Derlemede kullanilan cl.exe yollari (cc 'running:' satirlarinin ilk tirnakli ogesi ve
    # CMAKE_C_COMPILER) toplanir; sinamadaki cl.exe ile karsilastirilir (yalniz tanilama).
    $usedCompilers = New-Object 'System.Collections.Generic.List[string]'
    $caches = Get-CrateBuildFiles 'opusic-sys' @('CMakeCache.txt')
    if ($caches.Count -eq 0) { Write-Output "UYARI: opusic-sys CMakeCache.txt bulunamadi ($buildRoot)" }
    foreach ($c in $caches) {
        Write-Output "--- $c"
        $lines = @(Select-String -LiteralPath $c -Pattern '^(CMAKE_GENERATOR|CMAKE_C_COMPILER|CMAKE_C_FLAGS|CMAKE_C_FLAGS_RELEASE|CMAKE_CXX_FLAGS|CMAKE_CXX_FLAGS_RELEASE|CMAKE_BUILD_TYPE)(:[A-Z]+)?=' |
            ForEach-Object { $_.Line })
        $lines | ForEach-Object { Write-Output "  $_" }
        foreach ($l in $lines) {
            if ($l -match '^CMAKE_C_COMPILER(:[A-Z]+)?=(.+)$') { $usedCompilers.Add($Matches[2].Trim()) }
        }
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
            foreach ($r in $compileLines) {
                if ($r -match '^running: "([^"]+)"') { $usedCompilers.Add($Matches[1]) }
            }
            Write-Output ("--- {0}: {1} satir; derleme komutu {2} (/d1trimfile iceren {3}); /d1trimfile iceren tum satirlar {4}" -f
                $o, $all.Count, $compileLines.Count, $compileTrim.Count, $withTrim.Count)
            $sample = @($compileTrim + $withTrim + $compileLines + $runLines) | Select-Object -First 1
            if ($sample) {
                if ($sample.Length -gt 700) { $sample = $sample.Substring(0, 700) + ' ...' }
                Write-Output "  ornek: $sample"
            }
        }
    }
    # Yollar bicim farkini gidermek icin normalize edilir: cc 'running:' satiri Rust {:?}
    # bicimindedir ('\' -> '\\'), CMake '/' kullanir; buyuk/kucuk harf yok sayilir.
    $norm = { param([string]$p) $p.Trim().Trim('"').Replace('\\', '\').Replace('/', '\').ToLowerInvariant() }
    $distinct = @($usedCompilers | ForEach-Object { & $norm $_ } | Sort-Object -Unique)
    Write-Output "=== derlemede kullanilan C derleyicileri: $($distinct.Count)"
    $distinct | ForEach-Object { Write-Output "  derleyici: $_" }
    if (-not $cl) {
        Write-Output "  BILGI: sinama cl.exe'si yok; karsilastirma yapilmadi"
    } elseif ($distinct.Count -eq 0) {
        Write-Output "  UYARI: derleme komutlarindan derleyici yolu okunamadi; karsilastirma yapilmadi"
    } else {
        $probeNorm = & $norm $cl
        $other = @($distinct | Where-Object { $_ -ne $probeNorm })
        if ($other.Count -eq 0) { Write-Output "  TAMAM: sinama ile ayni cl.exe ($cl)" }
        else { Write-Output "  UYARI: sinama cl.exe'si ($cl) derlemede kullanilanlardan farkli: $($other -join '; ')" }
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
# T019: English README next to BENIOKU (byte copy, like BENIOKU: UTF-8 BOM + CRLF kept).
Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'README.txt') -Destination (Join-Path $dist 'README.txt')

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
$forbidden = @($userHome, $cargoHome, $rustupHome, $rootTrim, $targetTrim, $env:GITHUB_WORKSPACE, $env:RUNNER_TEMP,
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
