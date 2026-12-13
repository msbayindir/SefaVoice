# SefaVoice.exe sertlestirme denetimi (T013-A, ADR-009). Ag erisimi yok; yalniz dosyayi okur.
#
# PE basliklarini dogrudan okur (dumpbin metninin bicimine bagli degil):
#   1. Load config: DependentLoadFlags == 0x0800 (LOAD_LIBRARY_SEARCH_SYSTEM32;
#      /DEPENDENTLOADFLAG:0x800).
#   2. RT_MANIFEST (tur 24) kaynagi, kimlik 1: metni loga basilir; XML olarak ayristirilir;
#      TEK requestedExecutionLevel ELEMANI (level="asInvoker", uiAccess false), PerMonitorV2
#      ve Windows 10/11 supportedOS kimligi; requireAdministrator/highestAvailable hic yok.
#   3. RT_GROUP_ICON (tur 14) kaynaginda "SEFAVOICE" adli simge (build.rs + rc.exe).
#   4. -Forbidden ile verilen her metin (ornegin kullanici profili, calisma alani, CARGO_HOME)
#      ikilide YOK: ASCII (buyuk/kucuk harf duyarsiz, '\' ve '/' bicimleri) ve UTF-16LE.
#      Kalirsa butun farkli bulunuslar (metin basina en cok 20) baglamiyla yazilir.
#   5. BILGI (kapi degil, cikis kodunu etkilemez): kalan crate kaynak yollari ('/cargo' ile
#      baslayan Rust konumlari ve baslamayanlar ayri), 'opusic-sys-' ve '\celt\' yollari.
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
    # BOM ve dolgu (NUL/bosluk) XML ayristirmadan once atilir.
    $text = $text.Trim([char[]]@([char]0xFEFF, [char]0, [char]32, [char]13, [char]10, [char]9))
    # Tanilama: linker'in gomdugu manifest metni (sir icermez) loga basilir.
    Write-Output "--- gomulu manifest ($mSize bayt) ---"
    foreach ($line in ($text -split "`r?`n")) { Write-Output ("  | " + ($line -replace '[^\x20-\x7E\t]', '?')) }
    Write-Output "--- manifest sonu ---"
    $need = @(
        @('PerMonitorV2', 'PerMonitorV2'),
        @('Windows 10/11 supportedOS', '8e0f7a12-bfb3-4fe8-b9a5-48fd50a15a9a')
    )
    foreach ($n in $need) {
        if ($text.Contains($n[1])) { Ok "manifest: $($n[0])" } else { Fail "manifest: $($n[0]) yok" }
    }
    # Metin olarak HIC gecmemeli (yorum dahil; en kati bicim).
    foreach ($bad in @('requireAdministrator', 'highestAvailable')) {
        if ($text.IndexOf($bad, [System.StringComparison]::OrdinalIgnoreCase) -ge 0) { Fail "manifest: $bad var" }
    }
    # requestedExecutionLevel ELEMANLARI sayilir (link.exe manifesti yeniden yazarken acik
    # kapanis etiketi `</requestedExecutionLevel>` ekleyebilir; alt dize sayimi yanlis pozitif
    # verir). (a) XML ayristirma, ad alanindan bagimsiz (local-name); (b) capraz denetim:
    # yorumlar atildiktan sonra acilis etiketi regex'i (ad alani oneki olabilir).
    $xmlCount = -1
    $level = $null
    $uiAccess = $null
    try {
        $settings = New-Object System.Xml.XmlReaderSettings
        $settings.DtdProcessing = [System.Xml.DtdProcessing]::Prohibit
        $settings.XmlResolver = $null
        $reader = [System.Xml.XmlReader]::Create((New-Object System.IO.StringReader($text)), $settings)
        try {
            $doc = New-Object System.Xml.XmlDocument
            $doc.Load($reader)
        } finally {
            $reader.Close()
        }
        $nodes = $doc.SelectNodes("//*[local-name()='requestedExecutionLevel']")
        $xmlCount = $nodes.Count
        if ($xmlCount -ge 1) {
            $level = $nodes.Item(0).GetAttribute('level')
            $uiAccess = $nodes.Item(0).GetAttribute('uiAccess')
        }
    } catch {
        Fail "manifest: XML olarak ayristirilamadi: $($_.Exception.Message)"
    }
    $noComments = [regex]::Replace($text, '(?s)<!--.*?-->', '')
    $reCount = ([regex]::Matches($noComments, '<(?:[A-Za-z_][\w.-]*:)?requestedExecutionLevel(?=[\s/>])')).Count
    Write-Output "manifest: requestedExecutionLevel eleman sayisi: XML=$xmlCount, regex=$reCount"
    if ($xmlCount -ne 1 -or $reCount -ne 1) {
        Fail "manifest: requestedExecutionLevel eleman sayisi XML=$xmlCount regex=$reCount, beklenen 1"
    } elseif ($level -ceq 'asInvoker') {
        Ok "manifest: asInvoker (tek requestedExecutionLevel elemani)"
    } else {
        Fail "manifest: requestedExecutionLevel level='$level', beklenen 'asInvoker'"
    }
    if ($xmlCount -ge 1 -and $uiAccess -and $uiAccess -ne 'false') {
        Fail "manifest: uiAccess='$uiAccess', beklenen 'false'"
    }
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
# Her yasak metin icin BUTUN farkli bulunuslar raporlanir (bir kayit/metin en cok
# $MaxShow farkli baglam; her biri en cok ~40 bayt oncesi + ~120 bayt sonrasi).
$MaxShow = 20
$latin1 = [System.Text.Encoding]::GetEncoding(28591)
$hay = $latin1.GetString($bytes)

# $idx'teki bulunusun cevresindeki yazdirilabilir dizgi (ASCII ya da UTF-16LE). Ic ice islev
# cagrisi yok (binlerce bulunusta yavaslamasin).
function Get-Context([long]$idx, [bool]$wide, [int]$minLen, [int]$back, [int]$fwd) {
    $step = 1
    if ($wide) { $step = 2 }
    $len = $bytes.Length
    $s = $idx
    for ($n = 0; $n -lt $back; $n++) {
        $i = $s - $step
        if ($i -lt 0) { break }
        $b = $bytes[[int]$i]
        if ($b -lt 0x20 -or $b -gt 0x7E -or ($wide -and $bytes[[int]($i + 1)] -ne 0)) { break }
        $s = $i
    }
    $e = $idx
    for ($n = 0; $n -lt $fwd; $n++) {
        if (($e + $step) -gt $len) { break }
        $b = $bytes[[int]$e]
        if ($b -lt 0x20 -or $b -gt 0x7E -or ($wide -and $bytes[[int]($e + 1)] -ne 0)) { break }
        $e += $step
    }
    $e = [math]::Min([long]$len, [math]::Max($e, $idx + $minLen))
    if ($wide) { $t = [System.Text.Encoding]::Unicode.GetString($bytes, [int]$s, [int]($e - $s)) }
    else { $t = $latin1.GetString($bytes, [int]$s, [int]($e - $s)) }
    return ($t -replace '[^\x20-\x7E]', '.')
}

# Metnin (buyuk/kucuk harf duyarsiz) ASCII/UTF-8 ve UTF-16LE bulunuslari: ofset, genislik, uzunluk.
function Find-All([string]$text) {
    $found = New-Object 'System.Collections.Generic.List[object]'
    foreach ($wide in @($false, $true)) {
        if ($wide) { $nb = [System.Text.Encoding]::Unicode.GetBytes($text) }
        else { $nb = [System.Text.Encoding]::UTF8.GetBytes($text) }
        $needle = $latin1.GetString($nb)
        $idx = $hay.IndexOf($needle, [System.StringComparison]::OrdinalIgnoreCase)
        while ($idx -ge 0) {
            $found.Add([pscustomobject]@{ Off = [long]$idx; Wide = $wide; Len = $nb.Length })
            $idx = $hay.IndexOf($needle, $idx + 1, [System.StringComparison]::OrdinalIgnoreCase)
        }
    }
    return , $found.ToArray()
}

# Bulunuslari farkli baglamlara indirger ve yazdirir (en cok $max). Cikti dogrudan akisa
# gider: cagiran sonucu bir degiskene ATAMAMALI (atanirsa satirlar loga dusmez).
function Write-Hits($hits, [int]$max, [string]$prefix) {
    $ctx = [ordered]@{}
    $sorted = @($hits | Sort-Object -Property Off)
    $scan = [math]::Min($sorted.Count, 2000)
    if ($scan -lt $sorted.Count) { Write-Output "$prefix(ilk $scan bulunus incelendi; toplam $($sorted.Count))" }
    foreach ($h in ($sorted | Select-Object -First $scan)) {
        $enc = 'ascii'
        if ($h.Wide) { $enc = 'utf16' }
        $c = "[$enc] " + (Get-Context $h.Off $h.Wide $h.Len 40 120)
        if ($ctx.Contains($c)) { $ctx[$c].N++ }
        else { $ctx[$c] = [pscustomobject]@{ Off = $h.Off; N = 1 } }
    }
    $shown = 0
    foreach ($k in $ctx.Keys) {
        if ($shown -ge $max) { break }
        $v = $ctx[$k]
        Write-Output ("{0}0x{1:X8} (x{2}) {3}" -f $prefix, $v.Off, $v.N, $k)
        $shown++
    }
    Write-Output "$prefix$($ctx.Count) farkli baglam ($shown gosterildi)"
}

foreach ($f in $Forbidden) {
    if ([string]::IsNullOrWhiteSpace($f)) { continue }
    $variants = @(@($f, $f.Replace('\', '/'), $f.Replace('/', '\')) | Select-Object -Unique)
    $hits = New-Object 'System.Collections.Generic.List[object]'
    $seen = @{}
    foreach ($v in $variants) {
        foreach ($h in (Find-All $v)) {
            $key = "$($h.Off)/$($h.Wide)"
            if (-not $seen.ContainsKey($key)) { $seen[$key] = $true; $hits.Add($h) }
        }
    }
    if ($hits.Count -eq 0) { Ok "yerel yol yok: $f"; continue }
    Fail ("yerel yol ikilide: '{0}' {1} kez (ayrinti asagida)" -f $f, $hits.Count)
    Write-Hits $hits.ToArray() $MaxShow '    '
}

# Bilgi (kapi DEGIL; hicbir sey Fail etmez, cikis kodunu degistirmez). T013-D13:
#  (a) crate kaynak yollari ('registry\src\index.crates.io-', iki ayiriciyla): Rust panik
#      konumlari --remap-path-prefix sonrasi '/cargo' ile baslar ('/cargo\registry\...' ya da
#      '/cargo/registry/...'); onu OLMAYANLAR ayri sayilir (C `__FILE__` /d1trimfile sonrasi
#      '\registry\...' ya da yeniden eslenmemis yol). Kullanici/makine bilgisi zaten yukaridaki
#      yasak listeyle denetlenir; bu bolum yalniz ne kaldigini gosterir.
#  (b) libopus kaynak yollari ayrica: 'opusic-sys-' ve '<ayirici>celt<ayirici>'.
function Find-AllVariants([string[]]$texts) {
    $all = New-Object 'System.Collections.Generic.List[object]'
    $seen = @{}
    foreach ($t in $texts) {
        foreach ($h in (Find-All $t)) {
            $key = "$($h.Off)/$($h.Wide)"
            if (-not $seen.ContainsKey($key)) { $seen[$key] = $true; $all.Add($h) }
        }
    }
    return , $all.ToArray()
}

# Bulunusun hemen onundeki $n karakter (ASCII ya da UTF-16LE; dosya basinda daha az).
function Get-Before($h, [int]$n) {
    $w = 1
    if ($h.Wide) { $w = 2 }
    $s = [math]::Max([long]0, $h.Off - $n * $w)
    if ($h.Wide) { return [System.Text.Encoding]::Unicode.GetString($bytes, [int]$s, [int]($h.Off - $s)) }
    return $latin1.GetString($bytes, [int]$s, [int]($h.Off - $s))
}

$infoReg = Find-AllVariants @('registry\src\index.crates.io-', 'registry/src/index.crates.io-')
$infoRust = @($infoReg | Where-Object { (Get-Before $_ 7) -cmatch '^/cargo[\\/]$' })
$infoOther = @($infoReg | Where-Object { (Get-Before $_ 7) -cnotmatch '^/cargo[\\/]$' })
Write-Output ("BILGI: crate kaynak yolu 'registry\src\index.crates.io-' ikilide {0} kez (kapi degil): '/cargo' ile baslayan (Rust yeniden eslenmis) {1}; '/cargo' ile BASLAMAYAN {2}" -f
    $infoReg.Count, $infoRust.Count, $infoOther.Count)
if ($infoOther.Count -gt 0) {
    Write-Output "  BILGI: '/cargo' ile baslamayanlar (C __FILE__ ya da yeniden eslenmemis; kapi degil):"
    Write-Hits $infoOther 15 '    BILGI: '
}
if ($infoRust.Count -gt 0) {
    Write-Output "  BILGI: Rust yeniden eslenmis ornekler:"
    Write-Hits $infoRust 3 '    BILGI: '
}
$infoOpus = Find-AllVariants @('opusic-sys-')
Write-Output "BILGI: 'opusic-sys-' (libopus crate dizini) ikilide $($infoOpus.Count) kez (kapi degil)"
if ($infoOpus.Count -gt 0) { Write-Hits $infoOpus 10 '    BILGI: ' }
$infoCelt = Find-AllVariants @('\celt\', '/celt/', '\celt/', '/celt\')
Write-Output "BILGI: 'celt' kaynak yolu ('\celt\' ya da '/celt/'; libopus __FILE__) ikilide $($infoCelt.Count) kez (kapi degil)"
if ($infoCelt.Count -gt 0) { Write-Hits $infoCelt 10 '    BILGI: ' }

if ($script:fail -gt 0) {
    Write-Output "SONUC: $($script:fail) denetim KALDI ($Exe)"
    exit 1
}
Write-Output "SONUC: tum denetimler gecti ($Exe)"
exit 0
