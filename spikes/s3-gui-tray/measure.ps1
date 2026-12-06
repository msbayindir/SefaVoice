# T000/S3 ölçüm sarmalayıcısı. Spike'ı başlatır, ölçüm penceresi boyunca her saniye
# sürecin GPU motoru kullanımını (WMI GPUPerformanceCounters, yerelleştirilmemiş ad) ve
# CPU süresini örnekler; sonunda sürecin kapandığını doğrular. Sistem ayarı değiştirmez.
#
# Kullanım (PowerShell):
#   .\measure.ps1 -Renderer glow -Mode hidden -Measure 60 -Restore
#   Modlar: visible | minimized | hidden | destroyed     Renderer: glow | wgpu
param(
    [string]$Renderer = 'glow',
    [string]$Mode = 'hidden',
    [int]$Warm = 3,
    [int]$Settle = 3,
    [int]$Measure = 60,
    [switch]$Restore,
    [switch]$Manual
)
$ErrorActionPreference = 'Stop'
$exe = Join-Path $env:LOCALAPPDATA 'SefaVoice-build\s3\release\s3-gui-tray.exe'
if (-not (Test-Path $exe)) { throw "Derlenmiş spike yok: $exe (önce cargo build --release)" }
$runs = Join-Path $env:LOCALAPPDATA 'SefaVoice-build\s3\runs'
New-Item -ItemType Directory -Force $runs | Out-Null
$stamp = Get-Date -Format 'yyyyMMdd-HHmmss'
$out = Join-Path $runs "$Renderer-$Mode-$stamp.out.txt"
$argList = @('--renderer', $Renderer, '--mode', $Mode, '--warm', $Warm, '--settle', $Settle, '--measure', $Measure)
if ($Restore) { $argList += '--restore' }
if ($Manual) { $argList += '--manual' }
$p = Start-Process -FilePath $exe -ArgumentList $argList -PassThru -RedirectStandardOutput $out -WindowStyle Normal
Start-Sleep -Seconds ($Warm + $Settle)
$cpu0 = $p.TotalProcessorTime
$gpuSamples = @()
for ($i = 0; $i -lt $Measure; $i++) {
    $eng = Get-CimInstance Win32_PerfFormattedData_GPUPerformanceCounters_GPUEngine -ErrorAction SilentlyContinue |
        Where-Object { $_.Name -like "pid_$($p.Id)_*" }
    $sum = ($eng | Measure-Object -Property UtilizationPercentage -Sum).Sum
    if ($null -eq $sum) { $sum = 0 }
    $gpuSamples += [double]$sum
    Start-Sleep -Seconds 1
}
$p.Refresh()
$cpu1 = $p.TotalProcessorTime
$cpuPct = 100.0 * ($cpu1 - $cpu0).TotalSeconds / $Measure
$gpuNonZero = @($gpuSamples | Where-Object { $_ -gt 0 }).Count
$gpuMax = ($gpuSamples | Measure-Object -Maximum).Maximum
$gpuAvg = ($gpuSamples | Measure-Object -Average).Average
if (-not $p.WaitForExit(60000)) { Stop-Process -Id $p.Id -Force; "UYARI: süreç zaman aşımıyla durduruldu" }
"--- spike stdout ($out) ---"
Get-Content $out
"--- dış ölçüm ---"
"renderer=$Renderer mode=$Mode measure=${Measure}s  Get-Process CPU farkı: {0:N3}% tek çekirdek" -f $cpuPct
"GPU (süreç, tüm motorlar toplamı, 1 s örnek): ortalama={0:N2}% max={1:N2}% sıfırdan büyük örnek={2}/{3}" -f $gpuAvg, $gpuMax, $gpuNonZero, $gpuSamples.Count
$left = Get-Process -Name 's3-gui-tray' -ErrorAction SilentlyContinue
"kalan s3-gui-tray süreci: " + @($left).Count
