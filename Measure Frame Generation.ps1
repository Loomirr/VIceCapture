#Requires -Version 7.0
[CmdletBinding()]
param(
    [switch] $Live,
    [ValidateRange(5,120)] [int] $Seconds = 12,
    [ValidateRange(1,6)] [int] $Rounds = 2,
    [ValidateRange(1,2)] [int] $PatternRepeat = 2
)
$ErrorActionPreference = 'Stop'
$exe = Join-Path $PSScriptRoot 'target\release\VIceCapture.exe'
if (!(Test-Path -LiteralPath $exe)) { throw 'Build VIce Capture in release mode first.' }
$traceDir = Join-Path $PSScriptRoot ('target\framegen-' + (Get-Date -Format 'yyyyMMdd-HHmmss-fff'))
New-Item -ItemType Directory -Path $traceDir | Out-Null
$results = foreach ($round in 1..$Rounds) {
    $modes = if ($round % 2) { 'Fixed2x','60','120' } else { '120','60','Fixed2x' }
    foreach ($mode in $modes) {
        $csv = Join-Path $traceDir "$round-$mode.csv"
        $arguments = @('--size','1920x1080','--fps','60','--framegen','--engine','nvidia',
            '--quality','low','--cadence','deduplicate','--fg-budget-percent','100','--duplicate-threshold','0.16',
            '--no-rtx','--no-vsync','--no-audio','--no-stats','--overlay','hidden','--windowed',
            '--seconds',"$Seconds",'--timing-csv',$csv)
        $arguments += if ($mode -eq 'Fixed2x') { '--fg-multiplier','2' } else { '--target-fps',$mode }
        if (!$Live) { $arguments += '--test-pattern','--test-pattern-repeat',"$PatternRepeat" }
        $info = [Diagnostics.ProcessStartInfo]::new($exe)
        $info.UseShellExecute = $false
        $info.RedirectStandardOutput = $true
        $info.RedirectStandardError = $true
        foreach ($arg in $arguments) { $info.ArgumentList.Add($arg) }
        $process = [Diagnostics.Process]::Start($info)
        try {
            $output = $process.StandardOutput.ReadToEndAsync()
            $errors = $process.StandardError.ReadToEndAsync()
            if (!$process.WaitForExit(($Seconds + 120) * 1000)) { throw 'Frame generation run timed out.' }
            $log = $output.Result + [Environment]::NewLine + $errors.Result
            $log | Set-Content -LiteralPath "$csv.log"
            if ($process.ExitCode -ne 0 -or $log -notmatch '(?m)^NVIDIA VFG\r?$' -or $log -match '(?m)^NVIDIA VFG failed') {
                throw "NVIDIA frame generation run failed. See $csv.log"
            }
        } finally {
            if (!$process.HasExited) { $process.Kill(); $process.WaitForExit() }
            $process.Dispose()
        }
        $rows = @(Import-Csv -LiteralPath $csv | Where-Object { [double]$_.arrival_ms -ge 2000 })
        $originals = @($rows | Where-Object kind -eq original)
        if ($originals.Count -lt 2) { throw "Insufficient steady-state originals for $mode. Keep motion visible for live tests." }
        $ages = @($originals | ForEach-Object { [double]$_.receive_to_present_ms } | Sort-Object)
        $span = ([double]$rows[-1].present_return_ms - [double]$rows[0].present_return_ms) / 1000
        $originalSpan = ([double]$originals[-1].present_return_ms - [double]$originals[0].present_return_ms) / 1000
        [pscustomobject]@{
            Round = $round
            Mode = $mode
            'Original FPS' = [math]::Round(($originals.Count - 1) / $originalSpan, 2)
            'Output FPS' = [math]::Round(($rows.Count - 1) / $span, 2)
            'Original p95 ms' = [math]::Round($ages[[math]::Ceiling(0.95 * $ages.Count) - 1], 2)
            Generated = $rows.Count - $originals.Count
        }
    }
}
$results | Export-Csv -NoTypeInformation -LiteralPath (Join-Path $traceDir 'summary.csv')
$results | Format-Table -AutoSize
"Per-frame traces and logs: $traceDir"
