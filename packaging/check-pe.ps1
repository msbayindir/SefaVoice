# SefaVoice.exe sertlestirme denetimi (T013-A, ADR-009). Ag erisimi yok; yalniz dosyayi okur.
#
# PE basliklarini dogrudan okur (dumpbin metninin bicimine bagli degil):
#   1. Load config: DependentLoadFlags == 0x0800 (LOAD_LIBRARY_SEARCH_SYSTEM32;
#      /DEPENDENTLOADFLAG:0x800).
#   2. RT_MANIFEST (tur 24) kaynagi, kimlik 1: asInvoker, PerMonitorV2 ve Windows 10/11
#      supportedOS kimligi iceriyor; requireAdministrator/highestAvailable yok.
#   3. RT_GROUP_ICON (tur 14) kaynaginda "SEFAVOICE" adli simge (build.rs + rc.exe).
#   4. -Forbidden ile verilen her metin (ornegin kullanici profili, calisma alani, CARGO_HOME)
#      ikilide YOK: ASCII (buyuk/kucuk harf duyarsiz, '\' ve '/' bicimleri) ve UTF-16LE.
#
# Kullanim: pwsh -File packaging/check-pe.ps1 -Exe <yol> [-Forbidden <metin1>,<metin2>] [-NoIcon]
# Cikis kodu: 0 = hepsi gecti; 1 = en az bir denetim kaldi (her biri HATA: satiriyla).
# Not: bu dosya bilerek yalniz ASCII'dir (Windows PowerShell 5.1 BOM'suz dosyayi ANSI okur).

[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)][string]$Exe,
    [string[]]$Forbidden = @(),
    [switch]$NoIcon
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

$script:fail = 0
function Fail([string]$msg) { Write-Output "HATA: $msg"; $script:fail++ }
function Ok([string]$msg) { Write-Output "TAMAM: $msg" }

$bytes = [System.IO.File]::ReadAllBytes((Resolve-Path -LiteralPath $Exe).Path)
$HI = [uint32]2147483648   # 0x80000000 (PowerShell'de 0x80000000 isaretli Int32 olur)
$LO = [uint32]2147483647   # 0x7FFFFFFF

function U16([long]$o) { return [uint32][System.BitConverter]::ToUInt16($bytes, [int]$o) }
function U32([long]$o) { return [System.BitConverter]::ToUInt32($bytes, [int]$o) }

# --- PE basliklari -------------------------------------------------------------------------
$pe = U32 0x3C
if ((U32 $pe) -ne [uint32]0x00004550) { throw "PE imzasi yok: $Exe" }
$nsec = U16 ($pe + 6)
$optSize = U16 ($pe + 20)
$opt = $pe + 24
if ((U16 $opt) -ne 0x20B) { throw "PE32+ (x64) degil: $Exe" }
$nrva = U32 ($opt + 108)

function DataDir([int]$i) {
    if ($i -ge $nrva) { return @([uint32]0, [uint32]0) }
    return @((U32 ($opt + 112 + 8 * $i)), (U32 ($opt + 116 + 8 * $i)))
}

$sections = @()
for ($i = 0; $i -lt $nsec; $i++) {
    $s = $opt + $optSize + 40 * $i
    $va = U32 ($s + 12)
    $vsize = U32 ($s + 8)
    $rawSize = U32 ($s + 16)
    $sections += , @($va, [math]::Max([long]$vsize, [long]$rawSize), (U32 ($s + 20)))
}

function RvaToOffset([long]$rva) {
    foreach ($sec in $sections) {
        if ($rva -ge $sec[0] -and $rva -lt ($sec[0] + $sec[1])) { return [long]($rva - $sec[0] + $sec[2]) }
    }
    throw ("RVA bolumde degil: 0x{0:X}" -f $rva)
}

# --- 1. DependentLoadFlags ------------------------------------------------------------------
$lc = DataDir 10
if ($lc[0] -eq 0) {
    Fail "load config dizini yok (DependentLoadFlags okunamadi)"
} else {
    $lcOff = RvaToOffset $lc[0]
    $lcSize = U32 $lcOff
    if ($lcSize -lt 80) {
        Fail "load config cok kisa ($lcSize bayt); DependentLoadFlags alani yok"
    } else {
        $dlf = U16 ($lcOff + 78)
        if ($dlf -eq 0x800) { Ok ("DependentLoadFlags = 0x{0:X4}" -f $dlf) }
        else { Fail ("DependentLoadFlags = 0x{0:X4}, beklenen 0x0800" -f $dlf) }
    }
}

# --- Kaynak dizini yardimcilari -------------------------------------------------------------
$rsrc = DataDir 2
$resBase = $null
if ($rsrc[0] -ne 0) { $resBase = RvaToOffset $rsrc[0] }

function ResEntries([long]$dir) {
    $n = (U16 ($dir + 12)) + (U16 ($dir + 14))
    $list = @()
    for ($i = 0; $i -lt $n; $i++) {
        $e = $dir + 16 + 8 * $i
        $list += , @((U32 $e), (U32 ($e + 4)))
    }
    return , $list
}

function ResName([uint32]$nm) {
    if (($nm -band $HI) -ne 0) {
        $p = $resBase + ($nm -band $LO)
        $len = U16 $p
        return [System.Text.Encoding]::Unicode.GetString($bytes, [int]($p + 2), [int](2 * $len))
    }
    return [string]$nm
}

function ResSubdir([uint32]$off) { return $resBase + ($off -band $LO) }

$types = @{}
if ($null -ne $resBase) {
    foreach ($t in (ResEntries $resBase)) { $types[(ResName $t[0])] = $t[1] }
}

# --- 2. Manifest ----------------------------------------------------------------------------
if (-not $types.ContainsKey('24')) {
    Fail "RT_MANIFEST kaynagi yok (manifest gomulmemis)"
} else {
    $names = ResEntries (ResSubdir $types['24'])
    if ($names.Count -ne 1) { Fail "RT_MANIFEST kaynak sayisi $($names.Count), beklenen 1" }
    $first = $names[0]
    $id = ResName $first[0]
    if ($id -ne '1') { Fail "manifest kimligi $id, beklenen 1 (CREATEPROCESS_MANIFEST_RESOURCE_ID)" }
    $langs = ResEntries (ResSubdir $first[1])
    $dataEntry = $resBase + $langs[0][1]
    $mRva = U32 $dataEntry
    $mSize = U32 ($dataEntry + 4)
    $text = [System.Text.Encoding]::UTF8.GetString($bytes, [int](RvaToOffset $mRva), [int]$mSize)
    $need = @(
        @('asInvoker', 'level="asInvoker"'),
        @('PerMonitorV2', 'PerMonitorV2'),
        @('Windows 10/11 supportedOS', '8e0f7a12-bfb3-4fe8-b9a5-48fd50a15a9a')
    )
    foreach ($n in $need) {
        if ($text.Contains($n[1])) { Ok "manifest: $($n[0])" } else { Fail "manifest: $($n[0]) yok" }
    }
    foreach ($bad in @('requireAdministrator', 'highestAvailable')) {
        if ($text.Contains($bad)) { Fail "manifest: $bad var" }
    }
    $trust = ([regex]::Matches($text, 'requestedExecutionLevel')).Count
    if ($trust -ne 1) { Fail "manifest: requestedExecutionLevel sayisi $trust, beklenen 1" }
}

# --- 3. Simge -------------------------------------------------------------------------------
if ($NoIcon) {
    Write-Output "ATLANDI: simge denetimi (-NoIcon)"
} elseif (-not $types.ContainsKey('14')) {
    Fail "RT_GROUP_ICON kaynagi yok (simge gomulmemis; build.rs uyarisina bakin)"
} else {
    $iconNames = @((ResEntries (ResSubdir $types['14'])) | ForEach-Object { ResName $_[0] })
    if ($iconNames -contains 'SEFAVOICE') { Ok "simge: SEFAVOICE" } else { Fail "simge: SEFAVOICE yok ($($iconNames -join ','))" }
}

# --- 4. Yasak metinler (yerel yollar) -------------------------------------------------------
$latin1 = [System.Text.Encoding]::GetEncoding(28591)
$hay = $latin1.GetString($bytes)
foreach ($f in $Forbidden) {
    if ([string]::IsNullOrWhiteSpace($f)) { continue }
    $variants = @($f, $f.Replace('\', '/'), $f.Replace('/', '\')) | Select-Object -Unique
    $hit = $false
    foreach ($v in $variants) {
        $utf16 = $latin1.GetString([System.Text.Encoding]::Unicode.GetBytes($v))
        $utf8 = $latin1.GetString([System.Text.Encoding]::UTF8.GetBytes($v))
        foreach ($needle in @($utf8, $utf16)) {
            $idx = $hay.IndexOf($needle, [System.StringComparison]::OrdinalIgnoreCase)
            if ($idx -ge 0) {
                $hit = $true
                $ctx = $hay.Substring($idx, [math]::Min(120, $hay.Length - $idx)) -replace '[^\x20-\x7E]', '.'
                Fail ("yerel yol ikilide (ofset 0x{0:X}): {1}" -f $idx, $ctx)
            }
        }
    }
    if (-not $hit) { Ok "yerel yol yok: $f" }
}

if ($script:fail -gt 0) {
    Write-Output "SONUC: $($script:fail) denetim KALDI ($Exe)"
    exit 1
}
Write-Output "SONUC: tum denetimler gecti ($Exe)"
exit 0
