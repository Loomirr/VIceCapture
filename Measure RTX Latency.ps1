#Requires -Version 7.0
[CmdletBinding()]
param(
    [switch] $Live,
    [switch] $Fullscreen,
    [ValidateRange(5, 180)] [int] $Seconds = 12,
    [ValidateRange(360, 4320)] [int] $RtxHeight = 1440,
    [string] $RtxMode = 'streaming-medium',
    [string] $Size = '1920x1080',
    [ValidateRange(1, 240)] [int] $Fps = 60
)

$ErrorActionPreference = 'Stop'
$exe = Join-Path $PSScriptRoot 'target\release\vice-capture.exe'
if (!(Test-Path -LiteralPath $exe)) { throw 'Build the release executable first.' }
$config = Join-Path $PSScriptRoot 'settings.local.json'
$bench = Join-Path $PSScriptRoot ('target\rtx-benchmark-' + (Get-Date -Format 'yyyyMMdd-HHmmss-fff'))
New-Item -ItemType Directory -Path $bench | Out-Null

function Percentile([double[]] $Values, [double] $Fraction) {
    if (!$Values.Count) { return $null }
    $sorted = @($Values | Sort-Object)
    $sorted[[Math]::Ceiling($Fraction * $sorted.Count) - 1]
}

function Measure-Preview([bool] $Enabled) {
    $label = if ($Enabled) { 'RTX on' } else { 'RTX off' }
    $csv = Join-Path $bench ((($label).Replace(' ', '-').ToLowerInvariant()) + '.csv')
    $info = [System.Diagnostics.ProcessStartInfo]::new()
    $info.FileName = $exe
    $info.WorkingDirectory = $PSScriptRoot
    $info.UseShellExecute = $false
    $info.CreateNoWindow = $true
    $info.RedirectStandardOutput = $true
    $info.RedirectStandardError = $true

    $arguments = @('--config', $config, '--size', $Size, '--fps', $Fps.ToString(),
        '--rtx-height', $RtxHeight.ToString(), '--rtx-mode', $RtxMode,
        '--no-framegen', '--no-stats', '--no-audio', '--overlay', 'hidden',
        '--seconds', $Seconds.ToString(), '--timing-csv', $csv)
    $arguments += if ($Enabled) { '--rtx' } else { '--no-rtx' }
    if (!$Live) { $arguments += '--test-pattern' }
    $arguments += if ($Fullscreen) { '--fullscreen' } else { '--windowed' }
    foreach ($argument in $arguments) { $info.ArgumentList.Add([string]$argument) }

    $process = [System.Diagnostics.Process]::Start($info)
    $output = $process.StandardOutput.ReadToEndAsync()
    $errors = $process.StandardError.ReadToEndAsync()
    $samples = [System.Collections.Generic.List[object]]::new()
    $clock = [System.Diagnostics.Stopwatch]::StartNew()
    try {
        while (!$process.WaitForExit(125)) {
            $process.Refresh()
            if ($process.HasExited) { break }
            try {
                $samples.Add([pscustomobject]@{
                    elapsed = $clock.Elapsed.TotalSeconds
                    resident = $process.WorkingSet64 / 1MB
                    private = $process.PrivateMemorySize64 / 1MB
                })
            } catch [System.InvalidOperationException] {
                if ($process.HasExited) { break }
                throw
            }
        }
        $log = $output.Result + [Environment]::NewLine + $errors.Result
        $log | Set-Content -LiteralPath ($csv + '.log')
        if ($process.ExitCode -ne 0) { throw "$label failed. $log" }
    } finally {
        if (!$process.HasExited) { $process.Kill(); $process.WaitForExit() }
        $process.Dispose()
    }

    $frames = @(Import-Csv -LiteralPath $csv | Where-Object { [double]$_.arrival_ms -ge 2000 })
    if ($frames.Count -lt 2) { throw "$label produced too few steady-state frames." }
    $submitted = ($frames.Count - 1) * 1000 /
        ([double]$frames[-1].present_return_ms - [double]$frames[0].present_return_ms)
    $latency = Percentile $frames.receive_to_present_ms 0.95
    $rtxFrames = @($frames | Where-Object rtx_stage_ms)
    $stage = if ($rtxFrames.Count) { [math]::Round((Percentile $rtxFrames.rtx_stage_ms 0.95), 2) } else { $null }
    if ($Enabled -and $rtxFrames.Count -ne $frames.Count) { throw "$label missed RTX processing on steady-state frames." }
    $steadyMemory = @($samples | Where-Object { $_.elapsed -ge ($clock.Elapsed.TotalSeconds - $Seconds + 2) })
    if (!$steadyMemory.Count) { throw "$label had no steady-state memory samples." }
    [pscustomobject]@{
        Mode = $label
        'Submitted FPS' = [math]::Round($submitted, 2)
        'Present p95 ms' = [math]::Round($latency, 2)
        'RTX stage p95 ms' = $stage
        'RAM median MiB' = [math]::Round((Percentile $steadyMemory.resident 0.5), 1)
        'RAM peak MiB' = [math]::Round(($steadyMemory.resident | Measure-Object -Maximum).Maximum, 1)
        'Private commit median MiB' = [math]::Round((Percentile $steadyMemory.private 0.5), 1)
    }
}

$off = Measure-Preview $false
$on = Measure-Preview $true
@($off, $on) | Format-Table -AutoSize
'Added receipt-to-Present p95: {0:0.00} ms' -f ($on.'Present p95 ms' - $off.'Present p95 ms')
"Timing traces and logs: $bench"
