# T000/S3 ölçüm sarmalayıcısı. Spike'ı başlatır, ölçüm penceresi boyunca her saniye
# sürecin GPU motoru kullanımını (WMI GPUPerformanceCounters, yerelleştirilmemiş ad) ve
# CPU süresini örnekler; sonunda sürecin kapandığını doğrular. Sistem ayarı değiştirmez.
#
# Kullanım (PowerShell):
#   .\measure.ps1 -Renderer glow -Mode hidden -Measure 60 -Restore
#   Modlar: visible | minimized | hidden | hidden-quiet | destroyed     Renderer: glow | wgpu
#   CI: .\measure.ps1 -Exe <yol> -RunsDir <dizin> -Warm 2 -Settle 2 -Measure 8 -Restore -Timeout 30
param(
    [string]$Renderer = 'glow',
    [string]$Mode = 'hidden',
    [int]$Warm = 3,
    [int]$Settle = 3,
    [int]$Measure = 60,
    [switch]$Restore,
    [switch]$Manual,
    [string]$Exe = (Join-Path $env:LOCALAPPDATA 'SefaVoice-build\s3\release\s3-gui-tray.exe'),
    [string]$RunsDir = (Join-Path $env:LOCALAPPDATA 'SefaVoice-build\s3\runs'),
    # Spike'ın kendi bekçisi (--timeout, s). 0 = spike varsayılanı.
    [int]$Timeout = 0
)
$ErrorActionPreference = 'Stop'
if (-not (Test-Path $Exe)) { throw "Derlenmiş spike yok: $Exe (önce cargo build --release)" }
New-Item -ItemType Directory -Force $RunsDir | Out-Null
$stamp = Get-Date -Format 'yyyyMMdd-HHmmss'
$out = Join-Path $RunsDir "$Renderer-$Mode-$stamp.out.txt"
$err = Join-Path $RunsDir "$Renderer-$Mode-$stamp.err.txt"
$argList = @('--renderer', $Renderer, '--mode', $Mode, '--warm', $Warm, '--settle', $Settle, '--measure', $Measure)
if ($Restore) { $argList += '--restore' }
if ($Manual) { $argList += '--manual' }
if ($Timeout -gt 0) { $argList += @('--timeout', $Timeout) }
$p = Start-Process -FilePath $Exe -ArgumentList $argList -PassThru -RedirectStandardOutput $out -RedirectStandardError $err -WindowStyle Normal
$null = $p.Handle  # ExitCode'un sonradan okunabilmesi için tanıtıcıyı erkenden al
Start-Sleep -Seconds ($Warm + $Settle)
$p.Refresh()
$cpu0 = if ($p.HasExited) { [TimeSpan]::Zero } else { $p.TotalProcessorTime }
$gpuSamples = @()
# Örnekleme süreye bağlı (WMI sorgusu ~1 s sürebilir; sayaçla döngü ölçüm penceresini aşar).
$sw = [Diagnostics.Stopwatch]::StartNew()
while ($sw.Elapsed.TotalSeconds -lt ($Measure - 0.5)) {
    if ($p.HasExited) { break }
    $eng = Get-CimInstance Win32_PerfFormattedData_GPUPerformanceCounters_GPUEngine -ErrorAction SilentlyContinue |
        Where-Object { $_.Name -like "pid_$($p.Id)_*" }
    $sum = ($eng | Measure-Object -Property UtilizationPercentage -Sum).Sum
    if ($null -eq $sum) { $sum = 0 }
    $gpuSamples += [double]$sum
    $left = $Measure - $sw.Elapsed.TotalSeconds
    if ($left -gt 0) { Start-Sleep -Milliseconds ([int](1000 * [Math]::Min(1.0, $left))) }
}
$p.Refresh()
$cpuPct = $null
$elapsed = $sw.Elapsed.TotalSeconds
if (-not $p.HasExited) {
    $cpu1 = $p.TotalProcessorTime
    $cpuPct = 100.0 * ($cpu1 - $cpu0).TotalSeconds / $elapsed
}
$gpuNonZero = @($gpuSamples | Where-Object { $_ -gt 0 }).Count
$gpuMax = ($gpuSamples | Measure-Object -Maximum).Maximum
$gpuAvg = ($gpuSamples | Measure-Object -Average).Average
$waitMs = if ($Timeout -gt 0) { ($Timeout + 10) * 1000 } else { 60000 }
if (-not $p.WaitForExit($waitMs)) { Stop-Process -Id $p.Id -Force; "UYARI: süreç dış zaman aşımıyla durduruldu" }
"--- spike stdout ($out) ---"
Get-Content $out
if ((Test-Path $err) -and (Get-Item $err).Length -gt 0) { "--- spike stderr ---"; Get-Content $err }
"--- dış ölçüm ---"
"exit code: $($p.ExitCode)"
if ($null -ne $cpuPct) {
    "renderer=$Renderer mode=$Mode measure={1:N1}s  Get-Process CPU farkı: {0:N3}% tek çekirdek" -f $cpuPct, $elapsed
} else {
    "renderer=$Renderer mode=${Mode}: süreç ölçüm penceresinden önce çıktı (CPU farkı yok)"
}
"GPU (süreç, tüm motorlar toplamı, 1 s örnek): ortalama={0:N2}% max={1:N2}% sıfırdan büyük örnek={2}/{3}" -f $gpuAvg, $gpuMax, $gpuNonZero, $gpuSamples.Count
$left = Get-Process -Name 's3-gui-tray' -ErrorAction SilentlyContinue
"kalan s3-gui-tray süreci: " + @($left).Count
