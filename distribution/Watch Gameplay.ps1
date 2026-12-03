#Requires -Version 5.1
[CmdletBinding()]
param(
    [ValidateRange(1, 86400)] [int] $Seconds = 30,
    [ValidateRange(0, 2147483647)] [int] $ViewerId = 0,
    [string] $CsvPath
)
$ErrorActionPreference = 'Stop'

if (-not ('VIceGameplay.Reader' -as [type])) {
    Add-Type -TypeDefinition @'
using System;
using System.Collections.Generic;
using System.Runtime.InteropServices;
using System.Text;
namespace VIceGameplay {
    public static class Reader {
        [DllImport("user32", CharSet = CharSet.Unicode)]
        static extern IntPtr FindWindowEx(IntPtr parent, IntPtr after, string cls, string title);
        [DllImport("user32")] static extern bool IsWindowVisible(IntPtr window);
        [DllImport("user32")] static extern uint GetWindowThreadProcessId(IntPtr window, out int pid);
        [DllImport("user32")] static extern IntPtr GetWindow(IntPtr window, uint command);
        [DllImport("user32")] public static extern IntPtr GetDlgItem(IntPtr window, int id);
        [DllImport("user32", CharSet = CharSet.Unicode)] static extern bool PostMessage(IntPtr window, uint msg, IntPtr w, IntPtr l);
        [DllImport("user32", CharSet = CharSet.Unicode)]
        static extern int GetWindowText(IntPtr window, StringBuilder text, int length);
        [DllImport("user32", CharSet = CharSet.Unicode)]
        static extern IntPtr SendMessageTimeout(IntPtr window, uint msg, UIntPtr length, StringBuilder text, uint flags, uint timeout, out UIntPtr result);
        public static int PidOf(IntPtr window) {
            int id; GetWindowThreadProcessId(window, out id); return id;
        }
        public static IntPtr FindViewer(int id) {
            var matches = new List<IntPtr>();
            var win = IntPtr.Zero;
            while ((win = FindWindowEx(IntPtr.Zero, win, "ViceCapture.Main", null)) != IntPtr.Zero)
                if (id == 0 ? IsWindowVisible(win) : PidOf(win) == id) matches.Add(win);
            if (matches.Count == 0) throw new InvalidOperationException("No running VIce Capture viewer found on this desktop.");
            if (matches.Count > 1) throw new InvalidOperationException("Multiple viewers found. Set -ViewerId to a process ID: " +
                string.Join(", ", matches.ConvertAll(w => PidOf(w).ToString()).ToArray()));
            return matches[0];
        }
        public static IntPtr Hud(IntPtr main) {
            var win = IntPtr.Zero;
            while ((win = FindWindowEx(IntPtr.Zero, win, "ViceCapture.Hud", null)) != IntPtr.Zero)
                if (GetWindow(win, 4) == main && PidOf(win) == PidOf(main)) return win;
            return IntPtr.Zero;
        }
        public static IntPtr Dock(IntPtr main) {
            return FindWindowEx(main, IntPtr.Zero, "ViceCapture.Controls", null);
        }
        public static string TextOf(IntPtr win) {
            var text = new StringBuilder(4096);
            if (win == IntPtr.Zero) return "";
            if (GetWindowText(win, text, text.Capacity) > 0) return text.ToString();
            UIntPtr result;
            return SendMessageTimeout(win, 0x000D, (UIntPtr)(uint)text.Capacity, text, 2, 150, out result) != IntPtr.Zero
                ? text.ToString() : "";
        }
        public static bool Subscribe(IntPtr main) { return PostMessage(main, 0x8170, IntPtr.Zero, IntPtr.Zero); }
    }
}
'@
}
function Read-Number([string]$Text, [string]$Pattern) {
    if ($Text -match $Pattern) {
        return [double]::Parse($Matches[1], [Globalization.CultureInfo]::InvariantCulture)
    }
    return $null
}
function Read-Legacy([string]$Text) {
    $inputRate = Read-Number $Text '(?:Input|Capture)\s+([\d.]+)'
    $outputRate = Read-Number $Text 'Output\s+([\d.]+)'
    if ($null -eq $inputRate -and $null -eq $outputRate) { return }
    $game = Read-Number $Text '(?:Est\. game|Unique)\s+([\d.]+)'
    if ($Text -match 'No picture change') { $game = 0 }
    $skipped = Read-Number $Text 'Skipped\s+([\d.]+)'
    $generated = Read-Number $Text 'Generated\s+([\d.]+)'
    if ($null -ne $generated -and $null -eq $skipped) { $skipped = 0 }
    $parts = $Text.Split([char]0xb7)
    $ram = Read-Number $Text 'App RAM\s+([\d.]+)\s*MiB'
    $motion = @($parts | Where-Object { $_ -match '\b(VFG|NvOFFRUC|optical flow|XeSS.FG|DLSS.G|FSR.*FG)\b' } | ForEach-Object { $_.Trim() }) -join ', '
    [pscustomobject]@{
        input = $inputRate; game = $game; output = $outputRate; generated = $generated; skipped = $skipped
        p95_ms = Read-Number $Text 'Present p95\s+([\d.]+)'
        motion = $motion; effects = $null
        working_set_bytes = if ($null -ne $ram) { $ram * 1MB } else { $null }
        display_limit_hz = Read-Number $Text 'display limit\s*[^\d]*([\d.]+)'
        gpu_limit_x = Read-Number $Text 'GPU budget\s*[^\d]*([\d.]+)'
    }
}
function Format-Reading($Value) {
    if ($null -eq $Value) { return '-' }
    return '{0:F1}' -f $Value
}

$main = [VIceGameplay.Reader]::FindViewer($ViewerId)
$viewerProcessId = [VIceGameplay.Reader]::PidOf($main)
$viewer = Get-Process -Id $viewerProcessId -ErrorAction SilentlyContinue
$reading = [VIceGameplay.Reader]::GetDlgItem($main, 81)
$legacy = $reading -eq [IntPtr]::Zero
if ($legacy) {
    $hud = [VIceGameplay.Reader]::Hud($main)
    $dock = [VIceGameplay.Reader]::Dock($main)
    Write-Host 'Reading the older HUD caption. Enable the FPS overlay and Timing for current readings.'
} else {
    # A previous observer may have left its last snapshot in the control.
    $oldText = [VIceGameplay.Reader]::TextOf($reading)
    $lastSample = if ($oldText) { ($oldText | ConvertFrom-Json).sample } else { -1 }
}
if ($CsvPath -and (Test-Path -LiteralPath $CsvPath)) { throw "Choose a new CSV path. File already exists: $CsvPath" }
Write-Host "Watching VIce Capture PID $viewerProcessId for $Seconds s. A dash means the reading is unavailable."
$clock = [Diagnostics.Stopwatch]::StartNew()
$nextLegacy = 0
$nextPing = 0
$count = 0
$previousSetup = $null
while ($clock.Elapsed.TotalSeconds -lt $Seconds -or (!$legacy -and !$count -and $clock.Elapsed.TotalSeconds -lt 2.5)) {
    if (($viewer -and $viewer.HasExited) -or [VIceGameplay.Reader]::PidOf($main) -ne $viewerProcessId) { break }
    $now = $clock.ElapsedMilliseconds
    $data = $null
    if ($legacy -and $now -ge $nextLegacy) {
        $data = Read-Legacy ([VIceGameplay.Reader]::TextOf($hud))
        if ($data) {
            $firstLine = ([VIceGameplay.Reader]::TextOf($dock) -split '[\r\n]')[0]
            if ($firstLine -match '^\d+p\d') { $data.effects = $firstLine }
        }
        $nextLegacy = $now + 1000
    } elseif (-not $legacy) {
        if ($now -ge $nextPing) {
            if (-not [VIceGameplay.Reader]::Subscribe($main)) { throw 'The viewer could not be reached.' }
            $nextPing = $now + 1000
        }
        $json = [VIceGameplay.Reader]::TextOf($reading)
        if ($json) {
            $latest = $json | ConvertFrom-Json
            if ($latest.sample -ne $lastSample) {
                $data = $latest
                $lastSample = $latest.sample
            }
        }
    }
    if ($null -ne $data) {
        $workingSet = if ($null -ne $data.working_set_bytes) { [Math]::Round($data.working_set_bytes / 1MB, 1) }
                      elseif ($viewer -and !$viewer.HasExited) { $viewer.Refresh(); [Math]::Round($viewer.WorkingSet64 / 1MB, 1) }
        # Both rates cover the same Present interval, including SDK-reported generated pictures.
        $original = if ($null -ne $data.output -and $null -ne $data.generated) {
            [Math]::Max(0.0, [double]$data.output - [double]$data.generated)
        }
        $row = [pscustomobject][ordered]@{
            ElapsedSeconds = [Math]::Round($clock.Elapsed.TotalSeconds, 2)
            ObservedQpc100ns = [long]([decimal][Diagnostics.Stopwatch]::GetTimestamp() * 10000000 / [Diagnostics.Stopwatch]::Frequency)
            CaptureFPS = $data.input; GameFPS = $data.game; OutputFPS = $data.output
            OriginalFPS = $original; GeneratedFPS = $data.generated; SkippedPerSecond = $data.skipped
            ReplacedGameFramesPerSecond = $data.replaced_unique
            ReceiveToPresentP95Ms = $data.p95_ms; WorkingSetMiB = $workingSet
            Effects = $data.effects; Generation = $data.motion
            DisplayLimitHz = $data.display_limit_hz; GPULimitMultiplier = $data.gpu_limit_x
        }
        if ($CsvPath) {
            if ($count -eq 0) { $row | Export-Csv -LiteralPath $CsvPath -NoTypeInformation -NoClobber -Encoding UTF8 }
            else { $row | Export-Csv -LiteralPath $CsvPath -NoTypeInformation -Append -Encoding UTF8 }
        }
        $count++
        $labels = @($row.Effects, $row.Generation, $(if ($row.DisplayLimitHz) { "Display cap $($row.DisplayLimitHz) Hz" }),
            $(if ($row.GPULimitMultiplier) { "GPU cap $($row.GPULimitMultiplier)x" }))
        $state = ($labels | Where-Object { $_ }) -join ' | '
        if ($state -and $state -ne $previousSetup) { Write-Host $state; $previousSetup = $state }
        Write-Host ('{0,5:F1}s  in {1}  game {2}  out {3}  original {4}  generated {5}  skipped/s {6}  replaced/s {7}  p95 {8} ms  RAM {9} MiB' -f
            $row.ElapsedSeconds, (Format-Reading $row.CaptureFPS), (Format-Reading $row.GameFPS), (Format-Reading $row.OutputFPS),
            (Format-Reading $row.OriginalFPS), (Format-Reading $row.GeneratedFPS), (Format-Reading $row.SkippedPerSecond), (Format-Reading $row.ReplacedGameFramesPerSecond), (Format-Reading $row.ReceiveToPresentP95Ms), (Format-Reading $row.WorkingSetMiB))
    }
    Start-Sleep -Milliseconds 250
}
if (-not $count) {
    if ($legacy) { throw 'No readable timing caption. Enable the performance overlay and Timing, or update VIce Capture.' }
    throw 'No fresh sample arrived. The viewer may have closed or stopped responding.'
}
