param(
    [Parameter(Mandatory)][string]$Executable,
    [Parameter(Mandatory)][string]$OutputDirectory,
    [ValidateSet(500, 2000, 5000, 20000)][int]$Commands = 5000,
    [ValidateRange(1, 50)][int]$Rounds = 3,
    [string[]]$Trials = @(),
    [ValidateRange(1, 600)][int]$IdleSeconds = 4,
    [ValidateRange(0, 60000)][int]$StartupDelayMs = 4000,
    [ValidateRange(0, 60)][int]$WarnSeconds = 2,
    [ValidateRange(100, 60000)][int]$OpenTimeoutMs = 3000,
    [ValidateRange(100, 60000)][int]$HideTimeoutMs = 1500,
    [switch]$DryRun
)

# Windows GPUI palette latency harness. Starts ONE executable with a
# disposable synthetic profile (COMMANDEER_PROFILE_ROOT) and perf trace
# (COMMANDEER_PERF_TRACE), drives open/type, typing, navigation, result-count
# churn and hidden-idle trials, and records trace, geometry sampler and process
# measurements. -DryRun only generates the synthetic fixture/profile and a plan
# report; it never launches an app, sends input, moves the cursor or changes
# the foreground. The live run takes over the desktop: arrange exclusive desktop
# time, close every other Commandeer process, and do not touch the keyboard or
# mouse while it runs. Cursor and previous foreground are restored in finally;
# only the process this script started is stopped.

$ErrorActionPreference = 'Stop'
$allTrialNames = @('open-type', 'typing', 'navigation', 'churn', 'idle')
$openTypeDelays = @(0, 5, 15)
$typingDelays = @(8, 16, 33, 100)
$churnQueries = @('bkt-z', 'bkt-a', 'bkt-b', 'bkt-c', 'bkt-d', 'bkt-e', 'bkt-f', 'bkt-g', 'bkt-h')
$churnExpected = @(0, 1, 2, 12, 13, 14, 24, 25, 50)
$openTypeText = 'perf'
$openTypeCycles = 3
$utf8NoBom = New-Object Text.UTF8Encoding $false

function Get-NowIso { return (Get-Date).ToString('o') }

function Write-Utf8([string]$Path, [string]$Content) {
    $directory = Split-Path -Parent $Path
    if ($directory -and -not (Test-Path -LiteralPath $directory)) {
        New-Item -ItemType Directory -Path $directory -Force | Out-Null
    }
    [IO.File]::WriteAllText($Path, $Content, $utf8NoBom)
}

function Write-JsonFile([string]$Path, $Value) {
    Write-Utf8 $Path (ConvertTo-Json -InputObject $Value -Depth 16)
}

function Resolve-SelectedTrials([string[]]$Requested) {
    $selected = New-Object System.Collections.Generic.List[string]
    if ($null -eq $Requested -or $Requested.Count -eq 0) {
        foreach ($name in $allTrialNames) { $selected.Add($name) }
        return $selected.ToArray()
    }
    $lowerAll = @($allTrialNames | ForEach-Object { $_.ToLowerInvariant() })
    foreach ($entry in $Requested) {
        if ([string]::IsNullOrWhiteSpace($entry)) { continue }
        foreach ($part in ($entry -split '[,;]')) {
            $name = $part.Trim().ToLowerInvariant()
            if ([string]::IsNullOrEmpty($name)) { continue }
            if ($name -eq 'all') {
                foreach ($candidate in $allTrialNames) { if (-not $selected.Contains($candidate)) { $selected.Add($candidate) } }
                continue
            }
            if ($lowerAll -notcontains $name) { throw "Unknown trial '$part'. Known trials: $($allTrialNames -join ', ')" }
            $canonical = $allTrialNames[$lowerAll.IndexOf($name)]
            if (-not $selected.Contains($canonical)) { $selected.Add($canonical) }
        }
    }
    if ($selected.Count -eq 0) { throw 'No trials selected.' }
    $ordered = New-Object System.Collections.Generic.List[string]
    foreach ($name in $allTrialNames) { if ($selected.Contains($name)) { $ordered.Add($name) } }
    return $ordered.ToArray()
}

function Get-PlannedBlocks([string]$TrialName, [int]$RoundCount, [int]$IdleDurationSeconds) {
    $blocks = New-Object System.Collections.Generic.List[object]
    switch ($TrialName) {
        'open-type' {
            for ($round = 1; $round -le $RoundCount; $round++) {
                foreach ($delay in $openTypeDelays) {
                    $blocks.Add([ordered]@{
                        Name = "open-type/delay-${delay}ms/round-$round"
                        Details = [ordered]@{ DelayMs = $delay; Cycles = $openTypeCycles; Round = $round }
                    })
                }
            }
        }
        'typing' {
            for ($round = 1; $round -le $RoundCount; $round++) {
                foreach ($delay in $typingDelays) {
                    $blocks.Add([ordered]@{
                        Name = "typing/delay-${delay}ms/round-$round"
                        Details = [ordered]@{ DelayMs = $delay; Round = $round; Phases = @('one-character', 'broad', 'narrow', 'no-match', 'erase', 'retype') }
                    })
                }
            }
        }
        'navigation' {
            for ($round = 1; $round -le $RoundCount; $round++) {
                $blocks.Add([ordered]@{
                    Name = "navigation/hold-reverse/round-$round"
                    Details = [ordered]@{ Round = $round; Query = 'bkt-h'; ExpectedRows = 50 }
                })
                $blocks.Add([ordered]@{
                    Name = "navigation/enter/round-$round"
                    Details = [ordered]@{ Round = $round; Query = 'bkt-b'; ExpectedRows = 2; Action = 'Enter during held navigation' }
                })
            }
        }
        'churn' {
            for ($round = 1; $round -le $RoundCount; $round++) {
                foreach ($delay in $typingDelays) {
                    $blocks.Add([ordered]@{
                        Name = "churn/delay-${delay}ms/round-$round"
                        Details = [ordered]@{ DelayMs = $delay; Round = $round; ResultCounts = $churnExpected; Queries = $churnQueries }
                    })
                }
            }
        }
        'idle' {
            $blocks.Add([ordered]@{
                Name = 'idle/settled'
                Details = [ordered]@{ IdleSeconds = $IdleDurationSeconds }
            })
        }
    }
    return $blocks.ToArray()
}

function Get-NominalDurationSeconds([string[]]$TrialNames, [int]$RoundCount, [int]$IdleDurationSeconds, [int]$StartupDelayMs, [int]$WarnPauseSeconds) {
    $seconds = [double]($StartupDelayMs + $WarnPauseSeconds * 1000) / 1000.0
    $seconds += 0.4 # warm-up open/hide and trace baseline
    $delaySum = (($typingDelays | Measure-Object -Sum).Sum / 1000.0)
    foreach ($name in $TrialNames) {
        switch ($name) {
            'open-type' {
                $seconds += $RoundCount * (3.0 * $openTypeCycles * 0.20 + $openTypeCycles * ((($openTypeDelays | Measure-Object -Sum).Sum) / 1000.0))
            }
            'typing' {
                $seconds += $RoundCount * (4.0 * 0.735 + 25.0 * $delaySum)
            }
            'navigation' {
                $seconds += $RoundCount * 1.5
            }
            'churn' {
                $seconds += $RoundCount * (4.0 * 1.065 + 36.0 * $delaySum)
            }
            'idle' {
                $seconds += ($IdleDurationSeconds + 0.8)
            }
        }
    }
    return [Math]::Round($seconds, 1)
}

function Write-ProfileData([string]$DataDir, $Context) {
    New-Item -ItemType Directory -Path $DataDir -Force | Out-Null
    New-Item -ItemType Directory -Path (Join-Path $DataDir 'themes') -Force | Out-Null
    Write-JsonFile (Join-Path $DataDir 'config.json') $Context.Config
    Write-JsonFile (Join-Path $DataDir 'quicklinks.json') $Context.Quicklinks
    Write-JsonFile (Join-Path $DataDir 'notes.json') $Context.Notes
    Write-JsonFile (Join-Path $DataDir 'overrides.json') $Context.Overrides
    Write-JsonFile (Join-Path $DataDir 'rates.json') $Context.Rates
    Write-JsonFile (Join-Path $DataDir 'themes\synthetic-parity.json') $Context.Theme
    Write-Utf8 (Join-Path $DataDir '.identifier-migrated-v1') "Synthetic latency profile.`n"
}

function New-LatencyFixtures([string]$Root, [int]$ScriptCount, [string]$MarkerLogPath) {
    $scriptsDir = Join-Path $Root 'scripts'
    $filesDir = Join-Path $Root 'files'
    New-Item -ItemType Directory -Path $scriptsDir, $filesDir -Force | Out-Null
    Write-Utf8 (Join-Path $filesDir 'synthetic-alpha.txt') "Synthetic latency fixture file.`n"

    $scriptsForward = $scriptsDir.Replace('\', '/')
    $escapedMarker = $MarkerLogPath.Replace("'", "''")
    for ($index = 1; $index -le $ScriptCount; $index++) {
        $number = $index.ToString('00000')
        $tokens = New-Object System.Collections.Generic.List[string]
        if ($index -le 1) { $tokens.Add('"bkt-a"') }
        if ($index -le 2) { $tokens.Add('"bkt-b"') }
        if ($index -le 12) { $tokens.Add('"bkt-c"') }
        if ($index -le 13) { $tokens.Add('"bkt-d"') }
        if ($index -le 14) { $tokens.Add('"bkt-e"') }
        if ($index -le 24) { $tokens.Add('"bkt-f"') }
        if ($index -le 25) { $tokens.Add('"bkt-g"') }
        if ($index -le 50) { $tokens.Add('"bkt-h"') }
        $keywordLine = '[' + ($tokens -join ',') + ']'
        $forwardPath = $scriptsForward + '/lat' + $number + '.ps1'
        $body = @(
            "# @vicinae.title Perf Command $number",
            "# @vicinae.description Synthetic latency command $number",
            "# @vicinae.keywords $keywordLine",
            "Add-Content -LiteralPath '$escapedMarker' -Value 'script:$forwardPath'"
        ) -join "`n"
        $filePath = Join-Path $scriptsDir ('lat' + $number + '.ps1')
        [IO.File]::WriteAllText($filePath, $body + "`n", $utf8NoBom)
    }

    $scriptsForward = $scriptsDir.Replace('\', '/')
    $filesForward = $filesDir.Replace('\', '/')
    $todayDay = [int64][Math]::Floor(([DateTimeOffset]::UtcNow.ToUnixTimeSeconds()) / 86400)
    $config = [ordered]@{
        scripts_dir = $scriptsForward
        search_paths = @($filesForward)
        theme = 'Tokyo Night'
        transparency = 0
        palette_scale = 1.0
        ui_style = 'Default'
        auto_update = $false
        global_hotkey = 'Ctrl+Space'
        global_hotkey_game = 'Alt+Space'
        screenshot_hotkey = 'Insert'
        window_drag = $false
        per_monitor_alt_tab = $false
    }
    $quicklinks = @(
        [ordered]@{ id = 'synthetic-google'; name = 'Search Synthetic'; url = 'https://example.test/search?q={query}'; icon = $null }
        [ordered]@{ id = 'synthetic-open'; name = 'Open Synthetic Example'; url = 'https://example.test/'; icon = $null }
    )
    $notes = @(
        [ordered]@{ id = 'synthetic-note-1'; title = 'Synthetic Note'; content = "Synthetic note body for latency runs.`nSecond line." }
    )
    $overrides = [ordered]@{
        'builtin:settings' = [ordered]@{ alias = 'synprefs' }
    }
    $rates = [ordered]@{
        base = 'USD'
        date = '2026-12-19'
        rates = [ordered]@{ USD = 1.0; EUR = 0.9; GBP = 0.8; JPY = 150.0 }
        fetched_day = $todayDay
    }
    $theme = [ordered]@{
        name = 'Synthetic Parity'
        variables = [ordered]@{
            '--bg' = 'rgba(20, 24, 40, 0.88)'
            '--bg-tab' = 'rgba(28, 34, 56, 0.92)'
            '--bg-hover' = 'rgba(120, 200, 255, 0.08)'
            '--bg-select' = 'rgba(120, 200, 255, 0.16)'
            '--bg-select-hover' = 'rgba(120, 200, 255, 0.22)'
            '--bg-elevated' = 'rgba(24, 30, 50, 0.95)'
            '--border' = 'rgba(100, 140, 190, 0.30)'
            '--border-strong' = 'rgba(100, 140, 190, 0.50)'
            '--text' = '#d8e6ff'
            '--text-dim' = '#6f86a8'
            '--accent' = '#4cc2ff'
        }
    }
    return [pscustomobject]@{
        ScriptsDir = $scriptsDir
        ScriptsForward = $scriptsForward
        FilesDir = $filesDir
        Config = $config
        Quicklinks = $quicklinks
        Notes = $notes
        Overrides = $overrides
        Rates = $rates
        Theme = $theme
    }
}

function New-LatencyEnvironment([string]$OutputPath, [int]$ScriptCount, [string]$ExecutableDisplay, [switch]$ForDryRun) {
    $profileRoot = Join-Path (Join-Path $OutputPath 'profiles') 'native'
    $nativeDataDir = Join-Path (Join-Path $profileRoot 'roaming') 'dev.commandeer'
    $nativeCacheDir = Join-Path (Join-Path $profileRoot 'local') 'dev.commandeer'
    $nativeHomeDir = Join-Path $profileRoot 'home'
    $fixturesRoot = Join-Path $OutputPath 'fixtures'
    $scriptsDir = Join-Path $fixturesRoot 'scripts'
    $filesDir = Join-Path $fixturesRoot 'files'
    $tracePath = Join-Path (Join-Path $profileRoot 'perf') 'trace.csv'
    $markerLog = Join-Path (Join-Path $OutputPath 'markers') 'activated.log'
    $tracesDir = Join-Path $OutputPath 'traces'
    $geometryDir = Join-Path $OutputPath 'geometry'

    foreach ($path in @($fixturesRoot, (Join-Path $OutputPath 'profiles'), $tracesDir, $geometryDir, (Join-Path $OutputPath 'markers'))) {
        if (Test-Path -LiteralPath $path) { Remove-Item -LiteralPath $path -Recurse -Force }
    }
    foreach ($path in @($OutputPath, $fixturesRoot, $profileRoot, $nativeDataDir, $nativeCacheDir, $nativeHomeDir, $tracesDir, $geometryDir, (Join-Path $OutputPath 'markers'), (Join-Path $nativeHomeDir 'Documents'), (Join-Path $profileRoot 'perf'))) {
        New-Item -ItemType Directory -Path $path -Force | Out-Null
    }
    Write-Utf8 (Join-Path (Join-Path $nativeHomeDir 'Documents') 'synthetic-home.txt') "Synthetic home fixture.`n"

    $context = New-LatencyFixtures $fixturesRoot $ScriptCount $markerLog
    Write-ProfileData $nativeDataDir $context
    return [pscustomobject]@{
        ProfileRoot = $profileRoot
        NativeDataDir = $nativeDataDir
        NativeCacheDir = $nativeCacheDir
        NativeHomeDir = $nativeHomeDir
        FixturesRoot = $fixturesRoot
        ScriptsDir = $context.ScriptsDir
        ScriptsForward = $context.ScriptsForward
        FilesDir = $context.FilesDir
        TracePath = $tracePath
        MarkerLog = $markerLog
        TracesDir = $tracesDir
        GeometryDir = $geometryDir
        Config = $context.Config
    }
}

function Test-PathUnder([string]$Candidate, [string]$Base) {
    $candidateFull = [IO.Path]::GetFullPath($Candidate).TrimEnd('\') + '\'
    $baseFull = [IO.Path]::GetFullPath($Base).TrimEnd('\') + '\'
    return $candidateFull.StartsWith($baseFull, [StringComparison]::OrdinalIgnoreCase)
}

$selectedTrials = @(Resolve-SelectedTrials $Trials)
$outputPath = [IO.Path]::GetFullPath($OutputDirectory)
$executableDisplay = [IO.Path]::GetFullPath($Executable)
foreach ($productionRoot in @(
    (Join-Path $env:APPDATA 'dev.commandeer'),
    (Join-Path $env:LOCALAPPDATA 'dev.commandeer')
)) {
    if (Test-PathUnder $outputPath $productionRoot) {
        throw "Refusing to use the production Commandeer profile directory as the output directory: $outputPath"
    }
}
$nominalSeconds = Get-NominalDurationSeconds $selectedTrials $Rounds $IdleSeconds $StartupDelayMs $WarnSeconds

if ($DryRun) {
    $envInfo = New-LatencyEnvironment $outputPath $Commands $executableDisplay -ForDryRun
    $plannedTrials = New-Object System.Collections.Generic.List[object]
    foreach ($name in $selectedTrials) {
        $plannedTrials.Add([ordered]@{
            Name = $name
            Blocks = @(Get-PlannedBlocks $name $Rounds $IdleSeconds)
        })
    }
    $plan = [ordered]@{
        Harness = 'native/bench/windows-latency.ps1'
        Mode = 'dry-run'
        GeneratedAt = Get-NowIso
        OutputDirectory = $outputPath
        Executable = $executableDisplay
        Commands = $Commands
        Rounds = $Rounds
        IdleSeconds = $IdleSeconds
        SelectedTrials = $selectedTrials
        NativeProfileRoot = $envInfo.ProfileRoot
        Fixtures = [ordered]@{ Root = $envInfo.FixturesRoot; Scripts = $envInfo.ScriptsDir; Files = $envInfo.FilesDir; ScriptCount = $Commands }
        TracePath = $envInfo.TracePath
        MarkerLog = $envInfo.MarkerLog
        TracesDirectory = $envInfo.TracesDir
        GeometryDirectory = $envInfo.GeometryDir
        PlannedEnvironment = [ordered]@{
            COMMANDEER_PROFILE_ROOT = $envInfo.ProfileRoot
            COMMANDEER_PERF_TRACE = $envInfo.TracePath
            COMMANDEER_NO_AUTOHIDE = '1'
        }
        PlannedTrials = $plannedTrials.ToArray()
        NominalDurationSeconds = $nominalSeconds
        Validation = [ordered]@{
            Ok = $true
            DryRunLaunchedApplication = $false
            InputSent = $false
            CursorMoved = $false
            ForegroundChanged = $false
            ScriptFilesGenerated = $Commands
        }
    }
    $planPath = Join-Path $outputPath 'dry-run-report.json'
    Write-JsonFile $planPath $plan
    Write-Output "Dry run report: $planPath"
    Write-Output "Generated fixtures: $($envInfo.FixturesRoot)"
    Write-Output "Generated profile: $($envInfo.NativeDataDir)"
    Write-Output "Synthetic script files: $Commands"
    Write-Output "Selected trials ($($selectedTrials.Count)): $($selectedTrials -join ', ')"
    Write-Output "Nominal duration at Rounds=${Rounds}, IdleSeconds=${IdleSeconds}: $nominalSeconds s (design estimate, not a measured run)"
    return
}

$executablePath = (Resolve-Path -LiteralPath $Executable).Path
if (-not (Test-Path -LiteralPath $executablePath -PathType Leaf)) { throw "Executable not found: $Executable" }

$processNames = New-Object System.Collections.Generic.HashSet[string]([StringComparer]::OrdinalIgnoreCase)
foreach ($name in @('commandeer', 'commandeer-gpui', [IO.Path]::GetFileNameWithoutExtension($executablePath))) {
    if (-not [string]::IsNullOrWhiteSpace($name)) { [void]$processNames.Add($name) }
}
$existingInstances = @()
foreach ($processName in $processNames) {
    $existingInstances += @(Get-Process -Name $processName -ErrorAction SilentlyContinue)
}
if ($existingInstances.Count -gt 0) {
    $ids = @($existingInstances | ForEach-Object { "$($_.ProcessName):$($_.Id)" } | Sort-Object -Unique) -join ', '
    throw "Close other Commandeer instances before running the latency harness ($ids)."
}

$envInfo = New-LatencyEnvironment $outputPath $Commands $executableDisplay

$csharpSource = @'
using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.Globalization;
using System.Runtime.InteropServices;
using System.Text;
using System.Threading;

public static class LatencyWin32 {
    [StructLayout(LayoutKind.Sequential)]
    public struct Rect { public int Left, Top, Right, Bottom; }

    [StructLayout(LayoutKind.Sequential)]
    public struct Point { public int X, Y; }

    [StructLayout(LayoutKind.Sequential)]
    private struct MOUSEINPUT {
        public int dx;
        public int dy;
        public uint mouseData;
        public uint dwFlags;
        public uint time;
        public IntPtr dwExtraInfo;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct KEYBDINPUT {
        public ushort wVk;
        public ushort wScan;
        public uint dwFlags;
        public uint time;
        public IntPtr dwExtraInfo;
    }

    [StructLayout(LayoutKind.Explicit)]
    private struct INPUTUNION {
        [FieldOffset(0)] public MOUSEINPUT mi;
        [FieldOffset(0)] public KEYBDINPUT ki;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct INPUT {
        public uint type;
        public INPUTUNION u;
    }

    public delegate bool EnumWindowsProc(IntPtr window, IntPtr state);

    private const uint INPUT_KEYBOARD = 1;
    private const uint KEYEVENTF_KEYUP = 0x0002;
    private const uint KEYEVENTF_UNICODE = 0x0004;

    [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
    [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr window, out uint process);
    [DllImport("user32.dll")] public static extern uint GetCurrentThreadId();
    [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr window);
    [DllImport("user32.dll")] public static extern bool IsWindow(IntPtr window);
    [DllImport("user32.dll")] public static extern bool IsIconic(IntPtr window);
    [DllImport("user32.dll")] public static extern bool EnumWindows(EnumWindowsProc callback, IntPtr state);
    [DllImport("user32.dll")] public static extern IntPtr WindowFromPoint(Point point);
    [DllImport("user32.dll")] public static extern bool GetCursorPos(out Point point);
    [DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
    [DllImport("user32.dll")] public static extern IntPtr SetThreadDpiAwarenessContext(IntPtr context);
    [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr window, out Rect rectangle);
    [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr window);
    [DllImport("user32.dll")] public static extern bool BringWindowToTop(IntPtr window);
    [DllImport("user32.dll")] public static extern IntPtr SetFocus(IntPtr window);
    [DllImport("user32.dll")] public static extern bool AttachThreadInput(uint idAttach, uint idAttachTo, bool attach);
    [DllImport("user32.dll")] public static extern bool ShowWindow(IntPtr window, int command);
    [DllImport("user32.dll")] public static extern void SwitchToThisWindow(IntPtr window, bool altTab);
    [DllImport("user32.dll")] public static extern void mouse_event(uint flags, uint x, uint y, uint data, IntPtr extra);
    [DllImport("user32.dll", CharSet = CharSet.Unicode, EntryPoint = "MapVirtualKeyW")]
    private static extern uint MapVirtualKey(uint code, uint mapType);
    [DllImport("user32.dll", SetLastError = true)]
    private static extern uint SendInput(uint count, INPUT[] inputs, int size);

    private static INPUT VirtualKey(ushort vk, bool up) {
        INPUT input = new INPUT();
        input.type = INPUT_KEYBOARD;
        input.u.ki.wVk = vk;
        input.u.ki.wScan = (ushort)MapVirtualKey(vk, 0);
        input.u.ki.dwFlags = up ? KEYEVENTF_KEYUP : 0u;
        input.u.ki.time = 0;
        input.u.ki.dwExtraInfo = IntPtr.Zero;
        return input;
    }

    private static INPUT UnicodeUnit(ushort unit, bool up) {
        INPUT input = new INPUT();
        input.type = INPUT_KEYBOARD;
        input.u.ki.wVk = 0;
        input.u.ki.wScan = unit;
        input.u.ki.dwFlags = KEYEVENTF_UNICODE | (up ? KEYEVENTF_KEYUP : 0u);
        input.u.ki.time = 0;
        input.u.ki.dwExtraInfo = IntPtr.Zero;
        return input;
    }

    private static void SendAll(List<INPUT> events) {
        if (events.Count == 0) { return; }
        INPUT[] inputs = events.ToArray();
        uint sent = SendInput((uint)inputs.Length, inputs, Marshal.SizeOf(typeof(INPUT)));
        if (sent != (uint)inputs.Length) {
            throw new InvalidOperationException(
                "SendInput delivered " + sent + " of " + inputs.Length +
                " events (Win32 error " + Marshal.GetLastWin32Error() + ")."
            );
        }
    }

    public static uint Owner(IntPtr window) {
        uint process;
        GetWindowThreadProcessId(window, out process);
        return process;
    }

    public static uint ForegroundOwner() {
        return Owner(GetForegroundWindow());
    }

    public static void AssertForeground(uint pid1, uint pid2, string action) {
        uint owner = ForegroundOwner();
        if (owner == pid1 || (pid2 != 0 && owner == pid2)) { return; }
        throw new InvalidOperationException(
            "Safety abort: foreground owner " + owner + " is neither allowed process " + pid1 +
            (pid2 != 0 ? " nor own typing target " + pid2 : "") + " before " + action + "; input not sent."
        );
    }

    public static void SendChord(ushort[] vks, uint pid1, uint pid2, string action) {
        AssertForeground(pid1, pid2, action);
        List<INPUT> events = new List<INPUT>();
        for (int i = 0; i < vks.Length; i++) { events.Add(VirtualKey(vks[i], false)); }
        for (int i = vks.Length - 1; i >= 0; i--) { events.Add(VirtualKey(vks[i], true)); }
        SendAll(events);
    }

    public static void SendKeyDown(ushort vk, uint pid1, uint pid2, string action) {
        AssertForeground(pid1, pid2, action);
        List<INPUT> events = new List<INPUT>();
        events.Add(VirtualKey(vk, false));
        SendAll(events);
    }

    public static void SendKeyUp(ushort vk, uint pid1, uint pid2, string action) {
        AssertForeground(pid1, pid2, action);
        List<INPUT> events = new List<INPUT>();
        events.Add(VirtualKey(vk, true));
        SendAll(events);
    }

    public static void SendKeyTap(ushort vk, uint pid1, uint pid2, string action) {
        AssertForeground(pid1, pid2, action);
        List<INPUT> events = new List<INPUT>();
        events.Add(VirtualKey(vk, false));
        events.Add(VirtualKey(vk, true));
        SendAll(events);
    }

    public static void ReleaseVirtualKey(ushort vk) {
        List<INPUT> events = new List<INPUT>();
        events.Add(VirtualKey(vk, true));
        SendAll(events);
    }

    public static void SendTextChecked(string text, int delayMs, uint pid1, uint pid2, string action) {
        if (string.IsNullOrEmpty(text)) { return; }
        for (int index = 0; index < text.Length; index++) {
            AssertForeground(pid1, pid2, action + " character " + index);
            List<INPUT> events = new List<INPUT>();
            events.Add(UnicodeUnit(text[index], false));
            events.Add(UnicodeUnit(text[index], true));
            SendAll(events);
            if (delayMs > 0 && index < text.Length - 1) { Thread.Sleep(delayMs); }
        }
    }

    public static void SendBackspaceChecked(int count, int delayMs, uint pid1, uint pid2, string action) {
        for (int index = 0; index < count; index++) {
            AssertForeground(pid1, pid2, action + " backspace " + index);
            List<INPUT> events = new List<INPUT>();
            events.Add(VirtualKey(0x08, false));
            events.Add(VirtualKey(0x08, true));
            SendAll(events);
            if (delayMs > 0 && index < count - 1) { Thread.Sleep(delayMs); }
        }
    }

    public static IntPtr[] VisibleWindowHandles(uint processId) {
        List<IntPtr> windows = new List<IntPtr>();
        EnumWindows(delegate(IntPtr window, IntPtr state) {
            if (Owner(window) == processId && IsWindowVisible(window)) { windows.Add(window); }
            return true;
        }, IntPtr.Zero);
        return windows.ToArray();
    }

    public static void Click() {
        mouse_event(2u, 0u, 0u, 0u, IntPtr.Zero);
        mouse_event(4u, 0u, 0u, 0u, IntPtr.Zero);
    }

    public static bool FocusWindow(IntPtr window) {
        if (window == IntPtr.Zero) { return false; }
        if (GetForegroundWindow() == window) { return true; }
        if (IsIconic(window)) { ShowWindow(window, 9); }
        uint targetPid;
        uint targetThread = GetWindowThreadProcessId(window, out targetPid);
        uint currentThread = GetCurrentThreadId();
        IntPtr foreground = GetForegroundWindow();
        uint fgPid;
        uint fgThread = GetWindowThreadProcessId(foreground, out fgPid);
        bool attachedFg = false;
        bool attachedTarget = false;
        if (fgThread != 0 && fgThread != currentThread) {
            attachedFg = AttachThreadInput(currentThread, fgThread, true);
        }
        if (targetThread != 0 && targetThread != currentThread && targetThread != fgThread) {
            attachedTarget = AttachThreadInput(currentThread, targetThread, true);
        }
        try {
            BringWindowToTop(window);
            ShowWindow(window, 5);
            SetForegroundWindow(window);
            SetFocus(window);
        } finally {
            if (attachedTarget) { AttachThreadInput(currentThread, targetThread, false); }
            if (attachedFg) { AttachThreadInput(currentThread, fgThread, false); }
        }
        if (GetForegroundWindow() != window) {
            SwitchToThisWindow(window, true);
        }
        return GetForegroundWindow() == window;
    }
}

public class GeometrySampler {
    [DllImport("winmm.dll")] private static extern uint timeBeginPeriod(uint milliseconds);
    [DllImport("winmm.dll")] private static extern uint timeEndPeriod(uint milliseconds);

    private volatile bool running;
    private IntPtr hwnd;
    private Thread thread;
    private Stopwatch stopwatch;
    private List<string> rows = new List<string>();
    public int Samples;
    public int Changes;
    public int TopChanges;
    public int BottomChanges;
    public int LeftChanges;
    public int RightChanges;
    public int WidthChanges;
    public int HeightChanges;
    public int OriginShifts;
    public string FirstRect = "";
    public string LastRect = "";

    public static GeometrySampler Start(IntPtr window) {
        GeometrySampler sampler = new GeometrySampler();
        sampler.hwnd = window;
        sampler.running = true;
        sampler.stopwatch = Stopwatch.StartNew();
        sampler.thread = new Thread(sampler.Run);
        sampler.thread.IsBackground = true;
        sampler.thread.Priority = ThreadPriority.Highest;
        sampler.thread.Start();
        return sampler;
    }

    private void Run() {
        timeBeginPeriod(1);
        try {
            LatencyWin32.Rect previous = new LatencyWin32.Rect();
            bool havePrevious = false;
            while (running) {
                LatencyWin32.Rect current;
                if (LatencyWin32.GetWindowRect(hwnd, out current)) {
                    Samples++;
                    if (!havePrevious || current.Left != previous.Left || current.Top != previous.Top || current.Right != previous.Right || current.Bottom != previous.Bottom) {
                        if (havePrevious) {
                            Changes++;
                            if (current.Top != previous.Top) { TopChanges++; }
                            if (current.Bottom != previous.Bottom) { BottomChanges++; }
                            if (current.Left != previous.Left) { LeftChanges++; }
                            if (current.Right != previous.Right) { RightChanges++; }
                            if ((current.Right - current.Left) != (previous.Right - previous.Left)) { WidthChanges++; }
                            if ((current.Bottom - current.Top) != (previous.Bottom - previous.Top)) { HeightChanges++; }
                            if (current.Top != previous.Top || current.Left != previous.Left) { OriginShifts++; }
                        }
                        long elapsedNanos = (long)(stopwatch.ElapsedTicks * (1000000000.0 / Stopwatch.Frequency));
                        rows.Add(string.Format(
                            CultureInfo.InvariantCulture,
                            "{0},{1},{2},{3},{4},{5},{6}",
                            elapsedNanos, current.Left, current.Top, current.Right, current.Bottom,
                            current.Right - current.Left, current.Bottom - current.Top
                        ));
                        string rectText = current.Left + "," + current.Top + "," + current.Right + "," + current.Bottom;
                        if (!havePrevious) { FirstRect = rectText; }
                        LastRect = rectText;
                        previous = current;
                        havePrevious = true;
                    }
                }
                Thread.Sleep(1);
            }
        } finally {
            timeEndPeriod(1);
        }
    }

    public string[] Stop() {
        running = false;
        if (thread != null) { thread.Join(2000); }
        return rows.ToArray();
    }
}
'@
Add-Type -AssemblyName System.Windows.Forms, UIAutomationClient, UIAutomationTypes
if (-not ('LatencyWin32' -as [type])) {
    Add-Type -TypeDefinition $csharpSource
}

$script:outputPathForRun = $outputPath
$script:tracePath = $envInfo.TracePath
$script:markerLog = $envInfo.MarkerLog
$script:tracesDir = $envInfo.TracesDir
$script:geometryDir = $envInfo.GeometryDir
$script:scriptsDir = $envInfo.ScriptsDir
$script:scriptsForward = $envInfo.ScriptsForward
$script:openTimeoutMs = $OpenTimeoutMs
$script:hideTimeoutMs = $HideTimeoutMs
$script:idleSeconds = $IdleSeconds
$script:rounds = $Rounds
$script:app = $null
$script:appPid = 0
$script:fixturePid = $PID
$script:fixture = $null
$script:editor = $null
$script:paletteHwnd = [IntPtr]::Zero
$script:currentSampler = $null
$script:traceOffset = [long]0
$script:trialRecords = New-Object System.Collections.Generic.List[object]
$script:metadata = [ordered]@{
    Harness = 'native/bench/windows-latency.ps1'
    Mode = 'run'
    GeneratedAt = Get-NowIso
    FinishedAt = $null
    Error = $null
    Executable = $executablePath
    OutputDirectory = $outputPath
    Commands = $Commands
    Rounds = $Rounds
    IdleSeconds = $IdleSeconds
    SelectedTrials = $selectedTrials
    NativeProfileRoot = $envInfo.ProfileRoot
    TracePath = $envInfo.TracePath
    MarkerLog = $envInfo.MarkerLog
    TracesDirectory = $envInfo.TracesDir
    GeometryDirectory = $envInfo.GeometryDir
    NominalDurationSeconds = $nominalSeconds
    Trials = @()
}

function Save-Metadata {
    $script:metadata.FinishedAt = Get-NowIso
    $script:metadata.Trials = @($script:trialRecords.ToArray())
    Write-JsonFile (Join-Path $script:outputPathForRun 'trials.json') $script:metadata
}

function Assert-AppAlive {
    if ($null -eq $script:app) { throw 'Application process was not started.' }
    if ($script:app.HasExited) { throw "Application exited with code $($script:app.ExitCode)." }
}

function Get-PaletteWindow {
    if ($null -eq $script:app -or $script:app.HasExited) { return [IntPtr]::Zero }
    $windows = [LatencyWin32]::VisibleWindowHandles([uint32]$script:appPid)
    if ($windows.Length -eq 0) { return [IntPtr]::Zero }
    $best = [IntPtr]::Zero
    $bestArea = [int64]0
    foreach ($window in $windows) {
        $rect = New-Object LatencyWin32+Rect
        if (-not [LatencyWin32]::GetWindowRect($window, [ref]$rect)) { continue }
        $area = [int64]($rect.Right - $rect.Left) * [int64]($rect.Bottom - $rect.Top)
        if ($area -gt $bestArea) { $bestArea = $area; $best = $window }
    }
    return $best
}

function Assert-FixtureForeground([string]$Context) {
    Assert-AppAlive
    $owner = [LatencyWin32]::ForegroundOwner()
    if ($owner -ne [uint32]$script:fixturePid) {
        throw "Safety abort: foreground owner $owner is not own fixture $($script:fixturePid) before $Context; input not sent."
    }
}

function Assert-PaletteForeground([string]$Context) {
    Assert-AppAlive
    $foreground = [LatencyWin32]::GetForegroundWindow()
    $owner = [LatencyWin32]::Owner($foreground)
    if ($owner -ne [uint32]$script:appPid -or -not [LatencyWin32]::IsWindowVisible($foreground)) {
        throw "Safety abort: palette (pid $($script:appPid)) is not foreground (owner $owner) before $Context; input not sent."
    }
}

function Wait-PaletteForeground([int]$TimeoutMs, [string]$Context) {
    $timer = [Diagnostics.Stopwatch]::StartNew()
    while ($timer.ElapsedMilliseconds -lt $TimeoutMs) {
        Assert-AppAlive
        $foreground = [LatencyWin32]::GetForegroundWindow()
        $owner = [LatencyWin32]::Owner($foreground)
        if ($owner -eq [uint32]$script:appPid) {
            if ([LatencyWin32]::IsWindowVisible($foreground)) { return $foreground }
        } elseif ($owner -ne [uint32]$script:fixturePid -and $owner -ne 0) {
            # Owner 0 (no foreground window) is a normal transient during
            # activation; no input is sent while waiting, so keep polling.
            throw "Safety abort: foreground owner $owner is neither palette nor own fixture while waiting for palette ($Context)."
        }
        [Threading.Thread]::Sleep(4)
        [Windows.Forms.Application]::DoEvents()
    }
    throw "Palette did not open in foreground within $TimeoutMs ms ($Context)."
}

function Wait-PaletteHidden([int]$TimeoutMs, [string]$Context) {
    $timer = [Diagnostics.Stopwatch]::StartNew()
    while ($timer.ElapsedMilliseconds -lt $TimeoutMs) {
        Assert-AppAlive
        $visible = Get-PaletteWindow
        if ($visible -eq [IntPtr]::Zero) {
            $owner = [LatencyWin32]::ForegroundOwner()
            if ($owner -eq [uint32]$script:fixturePid) { return }
            # Owner 0 is the brief no-foreground gap between the palette hiding
            # and Windows activating the fixture again; keep polling.
            if ($owner -ne [uint32]$script:appPid -and $owner -ne 0) {
                throw "Safety abort: foreground owner $owner is neither palette nor own fixture after hide ($Context)."
            }
        }
        [Threading.Thread]::Sleep(4)
        [Windows.Forms.Application]::DoEvents()
    }
    throw "Palette did not hide within $TimeoutMs ms ($Context)."
}

function Wait-ActiveSettle([int]$Milliseconds, [string]$Context) {
    $timer = [Diagnostics.Stopwatch]::StartNew()
    while ($timer.ElapsedMilliseconds -lt $Milliseconds) {
        Assert-AppAlive
        $owner = [LatencyWin32]::ForegroundOwner()
        if ($owner -ne [uint32]$script:appPid -and $owner -ne [uint32]$script:fixturePid) {
            throw "Safety abort: foreground owner $owner left palette/own typing target during $Context."
        }
        [Threading.Thread]::Sleep(4)
    }
}

function Open-PaletteForTrial([string]$Context, [int]$SettleMs) {
    Assert-FixtureForeground "$Context hotkey"
    [LatencyWin32]::SendChord([uint16[]]@(0x11, 0x20), [uint32]$script:fixturePid, [uint32]0, "$Context palette hotkey")
    $window = Wait-PaletteForeground $script:openTimeoutMs $Context
    if ($script:paletteHwnd -eq [IntPtr]::Zero) { $script:paletteHwnd = $window }
    Assert-PaletteForeground "$Context after open"
    if ($SettleMs -gt 0) { Wait-ActiveSettle $SettleMs $Context }
    return $window
}

function Hide-PaletteSafe([string]$Context) {
    $visible = Get-PaletteWindow
    if ($visible -eq [IntPtr]::Zero) {
        Wait-PaletteHidden $script:hideTimeoutMs "$Context already hidden"
        return
    }
    $owner = [LatencyWin32]::ForegroundOwner()
    if ($owner -ne [uint32]$script:appPid) {
        if ($owner -eq [uint32]$script:fixturePid) {
            if (-not [LatencyWin32]::FocusWindow($visible)) {
                throw "Could not focus palette for dismissal ($Context); input not sent."
            }
            [Windows.Forms.Application]::DoEvents()
        } else {
            throw "Safety abort: foreground owner $owner is neither palette nor own fixture before dismissing ($Context)."
        }
    }
    Assert-PaletteForeground "$Context dismiss"
    $lengthBeforeHide = Get-TraceLength
    [LatencyWin32]::SendKeyTap(0x1B, [uint32]$script:appPid, [uint32]0, "$Context Escape")
    Wait-PaletteHidden $script:hideTimeoutMs $Context
    # perf::flush runs after shell::hide in the same hide path; wait for the
    # appended trace bytes so the next block and trial slice never miss them.
    $flushTimer = [Diagnostics.Stopwatch]::StartNew()
    while ($flushTimer.ElapsedMilliseconds -lt 1000) {
        if ((Get-TraceLength) -gt $lengthBeforeHide) { return }
        [Threading.Thread]::Sleep(2)
    }
    throw "Perf trace did not append on hide ($Context)."
}

function Send-SelectAllPalette {
    Assert-PaletteForeground 'select all'
    [LatencyWin32]::SendChord([uint16[]]@(0x11, 0x41), [uint32]$script:appPid, [uint32]0, 'select all')
    [Threading.Thread]::Sleep(8)
}

function Send-TextPalette([string]$Text, [int]$DelayMs) {
    Assert-PaletteForeground "text '$Text'"
    [LatencyWin32]::SendTextChecked($Text, $DelayMs, [uint32]$script:appPid, [uint32]0, "text '$Text'")
}

function Get-TraceLength {
    if (-not (Test-Path -LiteralPath $script:tracePath -PathType Leaf)) { return [long]0 }
    $stream = New-Object IO.FileStream($script:tracePath, [IO.FileMode]::Open, [IO.FileAccess]::Read, [IO.FileShare]::ReadWrite)
    try { return [long]$stream.Length } finally { $stream.Close() }
}

function Read-TraceSlice([string]$Path, [long]$Offset) {
    if (-not (Test-Path -LiteralPath $Path -PathType Leaf)) { return '' }
    $stream = New-Object IO.FileStream($Path, [IO.FileMode]::Open, [IO.FileAccess]::Read, [IO.FileShare]::ReadWrite)
    try {
        if ($Offset -gt $stream.Length) { $Offset = 0 }
        [void]$stream.Seek($Offset, [IO.SeekOrigin]::Begin)
        $count = [int]($stream.Length - $Offset)
        if ($count -le 0) { return '' }
        $bytes = New-Object byte[] $count
        $read = 0
        while ($read -lt $count) {
            $chunk = $stream.Read($bytes, $read, $count - $read)
            if ($chunk -le 0) { break }
            $read += $chunk
        }
        if ($read -eq 0) { return '' }
        return [Text.Encoding]::UTF8.GetString($bytes, 0, $read)
    } finally {
        $stream.Close()
    }
}

function Get-SafeTrialFileStem([string]$Name) {
    return ($Name -replace '[^A-Za-z0-9._-]', '-')
}

function New-TrialRecord([string]$Name) {
    $record = [ordered]@{
        Name = $Name
        StartedAt = Get-NowIso
        FinishedAt = $null
        TraceFile = $null
        GeometryFile = $null
        GeometrySummary = [ordered]@{
            Blocks = 0
            Samples = 0
            Changes = 0
            TopChanges = 0
            BottomChanges = 0
            LeftChanges = 0
            RightChanges = 0
            WidthChanges = 0
            HeightChanges = 0
            OriginShifts = 0
            Rows = 0
        }
        Blocks = @()
        IdleSummary = $null
        Error = $null
    }
    $stem = Get-SafeTrialFileStem $Name
    $geometryPath = Join-Path $script:geometryDir ($stem + '.csv')
    [IO.File]::WriteAllText($geometryPath, "block,elapsedNanos,left,top,right,bottom,width,height`n", $utf8NoBom)
    $record.GeometryFile = $geometryPath
    return $record
}

function Start-Block($TrialRecord, [string]$Name, $Details) {
    $block = [ordered]@{
        Name = $Name
        StartedAt = Get-NowIso
        FinishedAt = $null
        Details = $Details
        GeometrySummary = $null
    }
    $TrialRecord.Blocks = @($TrialRecord.Blocks) + @($block)
    return $block
}

function Finish-Block($Block) {
    $Block.FinishedAt = Get-NowIso
}

function Start-Sampler {
    if ($null -ne $script:currentSampler) { throw 'Internal error: geometry sampler already running.' }
    $script:currentSampler = [GeometrySampler]::Start($script:paletteHwnd)
}

function Stop-Sampler($TrialRecord, [string]$BlockName) {
    if ($null -eq $script:currentSampler) { return $null }
    $sampler = $script:currentSampler
    $script:currentSampler = $null
    $rows = @($sampler.Stop())
    $summary = [ordered]@{
        Samples = $sampler.Samples
        Changes = $sampler.Changes
        TopChanges = $sampler.TopChanges
        BottomChanges = $sampler.BottomChanges
        LeftChanges = $sampler.LeftChanges
        RightChanges = $sampler.RightChanges
        WidthChanges = $sampler.WidthChanges
        HeightChanges = $sampler.HeightChanges
        OriginShifts = $sampler.OriginShifts
        FirstRect = $sampler.FirstRect
        LastRect = $sampler.LastRect
        Rows = $rows.Length
    }
    if ($rows.Length -gt 0) {
        $lines = New-Object System.Collections.Generic.List[string]
        foreach ($row in $rows) { $lines.Add($BlockName + ',' + $row) }
        $append = ($lines -join "`n") + "`n"
        [IO.File]::AppendAllText($TrialRecord.GeometryFile, $append, $utf8NoBom)
    }
    $g = $TrialRecord.GeometrySummary
    $g.Blocks = [int]$g.Blocks + 1
    $g.Samples = [int]$g.Samples + [int]$summary.Samples
    $g.Changes = [int]$g.Changes + [int]$summary.Changes
    $g.TopChanges = [int]$g.TopChanges + [int]$summary.TopChanges
    $g.BottomChanges = [int]$g.BottomChanges + [int]$summary.BottomChanges
    $g.LeftChanges = [int]$g.LeftChanges + [int]$summary.LeftChanges
    $g.RightChanges = [int]$g.RightChanges + [int]$summary.RightChanges
    $g.WidthChanges = [int]$g.WidthChanges + [int]$summary.WidthChanges
    $g.HeightChanges = [int]$g.HeightChanges + [int]$summary.HeightChanges
    $g.OriginShifts = [int]$g.OriginShifts + [int]$summary.OriginShifts
    $g.Rows = [int]$g.Rows + [int]$summary.Rows
    return $summary
}

function Save-TrialTrace($TrialRecord, [long]$Offset) {
    $stem = Get-SafeTrialFileStem $TrialRecord.Name
    $path = Join-Path $script:tracesDir ($stem + '.csv')
    $slice = Read-TraceSlice $script:tracePath $Offset
    [IO.File]::WriteAllText($path, $slice, $utf8NoBom)
    $TrialRecord.TraceFile = $path
    $TrialRecord.TraceBytes = $slice.Length
    return (Get-TraceLength)
}

function Read-SelectedRowName([IntPtr]$Window) {
    for ($attempt = 0; $attempt -lt 20; $attempt++) {
        try {
            $root = [Windows.Automation.AutomationElement]::FromHandle($Window)
            if ($null -ne $root) {
                $condition = New-Object Windows.Automation.PropertyCondition(
                    [Windows.Automation.SelectionItemPattern]::IsSelectedProperty,
                    $true
                )
                $selected = $root.FindFirst([Windows.Automation.TreeScope]::Descendants, $condition)
                if ($null -ne $selected) {
                    $name = [string]$selected.Current.Name
                    if (-not [string]::IsNullOrWhiteSpace($name)) { return $name }
                }
            }
        } catch [Windows.Automation.ElementNotAvailableException] {
        }
        [Threading.Thread]::Sleep(20)
        [Windows.Forms.Application]::DoEvents()
    }
    return $null
}

function Get-ScriptIdForIndex([int]$Index) {
    return 'script:' + $script:scriptsForward + '/lat' + $Index.ToString('00000') + '.ps1'
}

function Invoke-OpenTypeTrial($TrialRecord) {
    for ($round = 1; $round -le $script:rounds; $round++) {
        foreach ($delay in $openTypeDelays) {
            $blockName = "open-type/delay-${delay}ms/round-$round"
            $block = Start-Block $TrialRecord $blockName ([ordered]@{ DelayMs = $delay; Cycles = $openTypeCycles; Round = $round })
            Start-Sampler
            try {
                for ($cycle = 1; $cycle -le $openTypeCycles; $cycle++) {
                    Assert-AppAlive
                    Assert-FixtureForeground "$blockName cycle $cycle"
                    if ($script:editor.Text.Length -gt 0) { $script:editor.Clear() }
                    [Windows.Forms.Application]::DoEvents()
                    [LatencyWin32]::SendChord([uint16[]]@(0x11, 0x20), [uint32]$script:fixturePid, [uint32]0, "$blockName hotkey")
                    if ($delay -gt 0) { [Threading.Thread]::Sleep($delay) }
                    [LatencyWin32]::SendTextChecked($openTypeText, 0, [uint32]$script:appPid, [uint32]$script:fixturePid, "$blockName text")
                    $window = Wait-PaletteForeground $script:openTimeoutMs "$blockName cycle $cycle"
                    if ($script:paletteHwnd -eq [IntPtr]::Zero) { $script:paletteHwnd = $window }
                    Wait-ActiveSettle 80 "$blockName cycle $cycle settle"
                    Hide-PaletteSafe "$blockName cycle $cycle dismiss"
                    [Threading.Thread]::Sleep(30)
                    [Windows.Forms.Application]::DoEvents()
                }
            } finally {
                $geometry = Stop-Sampler $TrialRecord $blockName
                $block.GeometrySummary = $geometry
                Finish-Block $block
            }
        }
    }
}

function Invoke-TypingTrial($TrialRecord) {
    for ($round = 1; $round -le $script:rounds; $round++) {
        foreach ($delay in $typingDelays) {
            $blockName = "typing/delay-${delay}ms/round-$round"
            $block = Start-Block $TrialRecord $blockName ([ordered]@{
                DelayMs = $delay
                Round = $round
                Phases = @('one-character', 'broad', 'narrow', 'no-match', 'erase', 'retype')
            })
            Start-Sampler
            try {
                [void](Open-PaletteForTrial "$blockName open" 80)
                Assert-PaletteForeground "$blockName one-character"
                Send-TextPalette 'p' 0
                Wait-ActiveSettle 80 "$blockName one-character settle"

                Assert-PaletteForeground "$blockName broad"
                Send-SelectAllPalette
                Send-TextPalette 'perf' $delay
                Wait-ActiveSettle 80 "$blockName broad settle"

                Assert-PaletteForeground "$blockName narrow"
                Send-SelectAllPalette
                Send-TextPalette '00042' $delay
                Wait-ActiveSettle 80 "$blockName narrow settle"

                Assert-PaletteForeground "$blockName no-match"
                Send-SelectAllPalette
                Send-TextPalette 'zzzzzzzz' $delay
                Wait-ActiveSettle 80 "$blockName no-match settle"

                Assert-PaletteForeground "$blockName erase"
                [LatencyWin32]::SendBackspaceChecked(8, $delay, [uint32]$script:appPid, [uint32]0, "$blockName erase")
                Wait-ActiveSettle 80 "$blockName erase settle"

                Assert-PaletteForeground "$blockName retype"
                Send-SelectAllPalette
                Send-TextPalette '00042' $delay
                Wait-ActiveSettle 80 "$blockName retype settle"

                Hide-PaletteSafe "$blockName dismiss"
                [Threading.Thread]::Sleep(30)
                [Windows.Forms.Application]::DoEvents()
            } finally {
                $geometry = Stop-Sampler $TrialRecord $blockName
                $block.GeometrySummary = $geometry
                Finish-Block $block
            }
        }
    }
}

function Invoke-ChurnTrial($TrialRecord) {
    for ($round = 1; $round -le $script:rounds; $round++) {
        foreach ($delay in $typingDelays) {
            $blockName = "churn/delay-${delay}ms/round-$round"
            $block = Start-Block $TrialRecord $blockName ([ordered]@{
                DelayMs = $delay
                Round = $round
                ResultCounts = $churnExpected
                Queries = $churnQueries
            })
            Start-Sampler
            try {
                [void](Open-PaletteForTrial "$blockName open" 80)
                for ($queryIndex = 0; $queryIndex -lt $churnQueries.Length; $queryIndex++) {
                    $query = $churnQueries[$queryIndex]
                    Assert-PaletteForeground "$blockName $query"
                    Send-SelectAllPalette
                    Send-TextPalette $query $delay
                    Wait-ActiveSettle 80 "$blockName $query settle"
                }
                Hide-PaletteSafe "$blockName dismiss"
                [Threading.Thread]::Sleep(30)
                [Windows.Forms.Application]::DoEvents()
            } finally {
                $geometry = Stop-Sampler $TrialRecord $blockName
                $block.GeometrySummary = $geometry
                Finish-Block $block
            }
        }
    }
}

function Invoke-NavigationTrial($TrialRecord) {
    for ($round = 1; $round -le $script:rounds; $round++) {
        $blockA = "navigation/hold-reverse/round-$round"
        $block = Start-Block $TrialRecord $blockA ([ordered]@{ Round = $round; Query = 'bkt-h'; ExpectedRows = 50 })
        Start-Sampler
        try {
            [void](Open-PaletteForTrial "$blockA open" 100)
            Send-SelectAllPalette
            Send-TextPalette 'bkt-h' 8
            Wait-ActiveSettle 80 "$blockA results settle"
            Assert-PaletteForeground "$blockA hold Down"
            try {
                [LatencyWin32]::SendKeyDown(0x28, [uint32]$script:appPid, [uint32]0, "$blockA Down hold")
                for ($repeat = 0; $repeat -lt 5; $repeat++) {
                    [Threading.Thread]::Sleep(25)
                    [LatencyWin32]::SendKeyDown(0x28, [uint32]$script:appPid, [uint32]0, "$blockA Down repeat")
                }
                [LatencyWin32]::SendKeyUp(0x28, [uint32]$script:appPid, [uint32]0, "$blockA Down release")
                Assert-PaletteForeground "$blockA reverse Up"
                [LatencyWin32]::SendKeyDown(0x26, [uint32]$script:appPid, [uint32]0, "$blockA Up reverse")
                for ($repeat = 0; $repeat -lt 2; $repeat++) {
                    [Threading.Thread]::Sleep(25)
                    [LatencyWin32]::SendKeyDown(0x26, [uint32]$script:appPid, [uint32]0, "$blockA Up repeat")
                }
                [LatencyWin32]::SendKeyUp(0x26, [uint32]$script:appPid, [uint32]0, "$blockA Up release")
            } catch {
                [LatencyWin32]::ReleaseVirtualKey(0x28)
                [LatencyWin32]::ReleaseVirtualKey(0x26)
                throw
            }
            Wait-ActiveSettle 80 "$blockA settle"
            Hide-PaletteSafe "$blockA dismiss"
            [Threading.Thread]::Sleep(30)
            [Windows.Forms.Application]::DoEvents()
        } finally {
            $geometry = Stop-Sampler $TrialRecord $blockA
            $block.GeometrySummary = $geometry
            Finish-Block $block
        }

        $blockB = "navigation/enter/round-$round"
        $block = Start-Block $TrialRecord $blockB ([ordered]@{ Round = $round; Query = 'bkt-b'; ExpectedRows = 2; Action = 'Enter during held navigation' })
        if (Test-Path -LiteralPath $script:markerLog) { Remove-Item -LiteralPath $script:markerLog -Force }
        Start-Sampler
        try {
            [void](Open-PaletteForTrial "$blockB open" 100)
            Send-SelectAllPalette
            Send-TextPalette 'bkt-b' 8
            Wait-ActiveSettle 80 "$blockB results settle"
            Assert-PaletteForeground "$blockB hold Down"
            try {
                [LatencyWin32]::SendKeyDown(0x28, [uint32]$script:appPid, [uint32]0, "$blockB Down hold")
                for ($repeat = 0; $repeat -lt 2; $repeat++) {
                    [Threading.Thread]::Sleep(25)
                    [LatencyWin32]::SendKeyDown(0x28, [uint32]$script:appPid, [uint32]0, "$blockB Down repeat")
                }
                [LatencyWin32]::SendKeyUp(0x28, [uint32]$script:appPid, [uint32]0, "$blockB Down release")
                Assert-PaletteForeground "$blockB reverse Up"
                [LatencyWin32]::SendKeyDown(0x26, [uint32]$script:appPid, [uint32]0, "$blockB Up reverse")
                [Threading.Thread]::Sleep(25)
                [LatencyWin32]::SendKeyDown(0x26, [uint32]$script:appPid, [uint32]0, "$blockB Up repeat")
                [LatencyWin32]::SendKeyUp(0x26, [uint32]$script:appPid, [uint32]0, "$blockB Up release")
                Assert-PaletteForeground "$blockB hold Down again"
                [LatencyWin32]::SendKeyDown(0x28, [uint32]$script:appPid, [uint32]0, "$blockB Down hold")
                for ($repeat = 0; $repeat -lt 2; $repeat++) {
                    [Threading.Thread]::Sleep(25)
                    [LatencyWin32]::SendKeyDown(0x28, [uint32]$script:appPid, [uint32]0, "$blockB Down repeat")
                }
                [Threading.Thread]::Sleep(30)
                $selectedName = Read-SelectedRowName $script:paletteHwnd
                if ([string]::IsNullOrWhiteSpace($selectedName)) {
                    throw "Could not read the selected accessibility row before Enter ($blockB); Enter withheld."
                }
                $match = [regex]::Match($selectedName, 'Perf Command (\d{5})')
                if (-not $match.Success) {
                    throw "Selected row name '$selectedName' did not identify a synthetic Perf Command ($blockB); Enter withheld."
                }
                $selectedNumber = [int]$match.Groups[1].Value
                # Fuzzy matching ranks every script whose joined keywords hold
                # "bkt-" followed by a later "b" (scripts 1..50), not only the
                # two exact bkt-b rows. Any synthetic script is safe to run; the
                # marker check below proves Enter ran the selected one.
                if ($selectedNumber -lt 1 -or $selectedNumber -gt 50) {
                    throw "Selected row index $selectedNumber is outside synthetic bkt rows 1..50 ($blockB); Enter withheld."
                }
                $expectedId = Get-ScriptIdForIndex $selectedNumber
                Assert-PaletteForeground "$blockB Enter activation"
                [LatencyWin32]::SendKeyTap(0x0D, [uint32]$script:appPid, [uint32]0, "$blockB Enter activation")
            } catch {
                [LatencyWin32]::ReleaseVirtualKey(0x28)
                throw
            } finally {
                [LatencyWin32]::ReleaseVirtualKey(0x28)
            }
            $waitTimer = [Diagnostics.Stopwatch]::StartNew()
            $lines = @()
            while ($waitTimer.ElapsedMilliseconds -lt 5000) {
                Assert-AppAlive
                $owner = [LatencyWin32]::ForegroundOwner()
                if ($owner -ne [uint32]$script:appPid -and $owner -ne [uint32]$script:fixturePid) {
                    throw "Safety abort: foreground owner $owner left palette/own fixture while waiting for activated script ($blockB)."
                }
                if (Test-Path -LiteralPath $script:markerLog -PathType Leaf) {
                    $lines = @(Get-Content -LiteralPath $script:markerLog -ErrorAction SilentlyContinue | Where-Object { $_.Trim().Length -gt 0 })
                    if ($lines.Count -ge 1) { break }
                }
                [Threading.Thread]::Sleep(20)
            }
            if ($lines.Count -eq 0) { throw "Activated script did not write $($script:markerLog) within 5000 ms ($blockB)." }
            [Threading.Thread]::Sleep(150)
            $lines = @(Get-Content -LiteralPath $script:markerLog -ErrorAction SilentlyContinue | Where-Object { $_.Trim().Length -gt 0 })
            if ($lines.Count -ne 1) {
                throw "Expected exactly one activation in marker log, found $($lines.Count) ($blockB): $($lines -join '; ')."
            }
            $actualId = $lines[0].Trim()
            if ($actualId -ne $expectedId) {
                throw "Activated id '$actualId' did not match selected row id '$expectedId' ($blockB)."
            }
            $block.Details['ActivatedId'] = $actualId
            $block.Details['ActivationCount'] = 1
            Hide-PaletteSafe "$blockB dismiss"
            [Threading.Thread]::Sleep(30)
            [Windows.Forms.Application]::DoEvents()
        } finally {
            $geometry = Stop-Sampler $TrialRecord $blockB
            $block.GeometrySummary = $geometry
            Finish-Block $block
        }
    }
}

function Invoke-IdleTrial($TrialRecord) {
    $block = Start-Block $TrialRecord 'idle/settled' ([ordered]@{ IdleSeconds = $script:idleSeconds })
    try {
        Assert-FixtureForeground 'idle start'
        $settleTimer = [Diagnostics.Stopwatch]::StartNew()
        while ($settleTimer.ElapsedMilliseconds -lt 500) {
            Assert-AppAlive
            $owner = [LatencyWin32]::ForegroundOwner()
            if ($owner -ne [uint32]$script:fixturePid) {
                throw "Safety abort: foreground owner $owner left own fixture while settling for hidden idle."
            }
            [Threading.Thread]::Sleep(25)
        }
        $bytesBefore = Get-TraceLength
        $script:app.Refresh()
        $cpuBefore = $script:app.TotalProcessorTime.TotalMilliseconds
        $handlesBefore = $script:app.HandleCount
        $privateBefore = $script:app.PrivateMemorySize64
        $workingBefore = $script:app.WorkingSet64
        $threadsBefore = $script:app.Threads.Count
        $idleTimer = [Diagnostics.Stopwatch]::StartNew()
        while ($idleTimer.Elapsed.TotalSeconds -lt $script:idleSeconds) {
            Assert-AppAlive
            $owner = [LatencyWin32]::ForegroundOwner()
            if ($owner -ne [uint32]$script:fixturePid) {
                throw "Safety abort: foreground owner $owner left own fixture during hidden idle."
            }
            [Threading.Thread]::Sleep(50)
        }
        $script:app.Refresh()
        $cpuAfter = $script:app.TotalProcessorTime.TotalMilliseconds
        $handlesAfter = $script:app.HandleCount
        $privateAfter = $script:app.PrivateMemorySize64
        $workingAfter = $script:app.WorkingSet64
        $threadsAfter = $script:app.Threads.Count
        $bytesAfterIdle = Get-TraceLength
        $offset = $bytesBefore
        [void](Open-PaletteForTrial 'idle probe' 100)
        Hide-PaletteSafe 'idle probe dismiss'
        [Threading.Thread]::Sleep(120)
        $bytesAfterProbe = Get-TraceLength
        $slice = Read-TraceSlice $script:tracePath $offset
        $eventLines = @($slice -split "`r?`n" | Where-Object { $_.Trim().Length -gt 0 })
        $probeStart = -1
        for ($index = 0; $index -lt $eventLines.Length; $index++) {
            $parts = $eventLines[$index].Split(',')
            if ($parts.Length -ge 2 -and $parts[1].Trim() -eq 'Hotkey') { $probeStart = $index; break }
        }
        if ($probeStart -ge 0) {
            $hiddenEvents = $probeStart
            $probeEvents = $eventLines.Length - $probeStart
        } else {
            $hiddenEvents = $eventLines.Length
            $probeEvents = 0
        }
        $durationMs = [Math]::Round($idleTimer.Elapsed.TotalMilliseconds, 3)
        $block.Details['DurationMs'] = $durationMs
        $block.Details['HiddenBufferedEvents'] = $hiddenEvents
        $block.Details['ProbeEvents'] = $probeEvents
        $TrialRecord.IdleSummary = [ordered]@{
            DurationMs = $durationMs
            CpuTimeMs = [Math]::Round($cpuAfter - $cpuBefore, 3)
            HandleCountBefore = $handlesBefore
            HandleCountAfter = $handlesAfter
            HandleDelta = $handlesAfter - $handlesBefore
            PrivateMemoryBytesBefore = $privateBefore
            PrivateMemoryBytesAfter = $privateAfter
            PrivateMemoryDeltaBytes = $privateAfter - $privateBefore
            WorkingSetBytesBefore = $workingBefore
            WorkingSetBytesAfter = $workingAfter
            ThreadCountBefore = $threadsBefore
            ThreadCountAfter = $threadsAfter
            TraceBytesBefore = $bytesBefore
            TraceBytesAfterIdle = $bytesAfterIdle
            TraceBytesAfterProbe = $bytesAfterProbe
            HiddenBufferedEvents = $hiddenEvents
            ProbeEvents = $probeEvents
            ProbeStartFound = ($probeStart -ge 0)
        }
    } finally {
        Finish-Block $block
    }
}

$oldDpi = [LatencyWin32]::SetThreadDpiAwarenessContext([IntPtr](-4))
$oldCursor = New-Object LatencyWin32+Point
$cursorCaptured = [LatencyWin32]::GetCursorPos([ref]$oldCursor)
$oldForeground = [LatencyWin32]::GetForegroundWindow()
$oldForegroundPid = [uint32]0
if ($oldForeground -ne [IntPtr]::Zero) { $oldForegroundPid = [LatencyWin32]::Owner($oldForeground) }
$failure = $null

try {
    if ($WarnSeconds -gt 0) {
        Write-Warning ("windows-latency is about to take the desktop, move the cursor, change the foreground window and send synthetic input for roughly {0} s (nominal estimate at Rounds={1}). Keep your hands off the keyboard and mouse; Ctrl+C aborts, restores cursor/foreground and stops only the process this script started." -f $nominalSeconds, $Rounds)
        Start-Sleep -Seconds $WarnSeconds
    }
    $script:fixture = New-Object Windows.Forms.Form
    $script:fixture.Text = 'Commandeer latency fixture'
    $script:fixture.FormBorderStyle = [Windows.Forms.FormBorderStyle]::None
    $script:fixture.StartPosition = [Windows.Forms.FormStartPosition]::Manual
    $script:fixture.TopMost = $true
    $script:fixture.ShowInTaskbar = $false
    $screen = [Windows.Forms.Screen]::FromPoint((New-Object Drawing.Point($oldCursor.X, $oldCursor.Y)))
    $script:fixture.Bounds = $screen.WorkingArea
    $script:fixture.BackColor = [Drawing.Color]::FromArgb(46, 52, 68)
    $script:editor = New-Object Windows.Forms.TextBox
    $script:editor.Location = New-Object Drawing.Point(24, 24)
    $script:editor.Width = 240
    $script:fixture.Controls.Add($script:editor)
    $script:fixture.Show()
    $script:fixture.Activate()
    $script:editor.Focus() | Out-Null
    [Windows.Forms.Application]::DoEvents()
    if ([LatencyWin32]::ForegroundOwner() -ne [uint32]$PID) {
        $point = New-Object LatencyWin32+Point
        $point.X = $script:fixture.Left + [int]($script:fixture.Width / 2)
        $point.Y = $script:fixture.Top + [int]($script:fixture.Height / 2)
        if ([LatencyWin32]::Owner([LatencyWin32]::WindowFromPoint($point)) -eq [uint32]$PID) {
            [void][LatencyWin32]::SetCursorPos($point.X, $point.Y)
            [LatencyWin32]::Click()
            [Windows.Forms.Application]::DoEvents()
        }
    }
    if ([LatencyWin32]::ForegroundOwner() -ne [uint32]$PID) { throw 'The synthetic fixture could not take foreground.' }
    [void][LatencyWin32]::SetCursorPos($script:fixture.Right - 32, $script:fixture.Bottom - 32)

    $startInfo = New-Object Diagnostics.ProcessStartInfo
    $startInfo.FileName = $executablePath
    $startInfo.WorkingDirectory = $outputPath
    $startInfo.UseShellExecute = $false
    $startInfo.CreateNoWindow = $true
    $startInfo.EnvironmentVariables['COMMANDEER_PROFILE_ROOT'] = $envInfo.ProfileRoot
    $startInfo.EnvironmentVariables['COMMANDEER_PERF_TRACE'] = $envInfo.TracePath
    $startInfo.EnvironmentVariables['COMMANDEER_NO_AUTOHIDE'] = '1'
    $script:app = [Diagnostics.Process]::Start($startInfo)
    $script:appPid = $script:app.Id
    $startupTimer = [Diagnostics.Stopwatch]::StartNew()
    while ($startupTimer.ElapsedMilliseconds -lt $StartupDelayMs) {
        Assert-AppAlive
        [Windows.Forms.Application]::DoEvents()
        [Threading.Thread]::Sleep(25)
    }
    Assert-AppAlive
    if ([LatencyWin32]::ForegroundOwner() -ne [uint32]$PID) {
        $script:fixture.Activate()
        [Windows.Forms.Application]::DoEvents()
    }
    if ([LatencyWin32]::ForegroundOwner() -ne [uint32]$PID) { throw 'The synthetic fixture lost foreground before the first open.' }
    $script:fixture.TopMost = $false
    [Windows.Forms.Application]::DoEvents()

    # Warm-up open/hide flushes startup trace events and caches the palette HWND.
    [LatencyWin32]::SendChord([uint16[]]@(0x11, 0x20), [uint32]$script:fixturePid, [uint32]0, 'warm-up hotkey')
    $warmWindow = Wait-PaletteForeground $script:openTimeoutMs 'warm-up'
    $script:paletteHwnd = $warmWindow
    Wait-ActiveSettle 150 'warm-up settle'
    Hide-PaletteSafe 'warm-up dismiss'
    [Threading.Thread]::Sleep(150)
    [Windows.Forms.Application]::DoEvents()
    $script:traceOffset = Get-TraceLength

    foreach ($trialName in $selectedTrials) {
        $record = New-TrialRecord $trialName
        $script:trialRecords.Add($record)
        $trialOffset = $script:traceOffset
        try {
            switch ($trialName) {
                'open-type' { Invoke-OpenTypeTrial $record }
                'typing' { Invoke-TypingTrial $record }
                'navigation' { Invoke-NavigationTrial $record }
                'churn' { Invoke-ChurnTrial $record }
                'idle' { Invoke-IdleTrial $record }
                default { throw "Unknown trial '$trialName'." }
            }
        } catch {
            $record.Error = $_.Exception.Message
            throw
        } finally {
            $record.FinishedAt = Get-NowIso
            $script:traceOffset = Save-TrialTrace $record $trialOffset
            Save-Metadata
        }
        Write-Output ("Trial {0}: started {1}, finished {2}, trace {3}" -f $record.Name, $record.StartedAt, $record.FinishedAt, $record.TraceFile)
    }
} catch {
    $failure = $_
    $script:metadata.Error = $_.Exception.Message
} finally {
    if ($null -ne $script:currentSampler) {
        try { [void]$script:currentSampler.Stop() } catch {}
        $script:currentSampler = $null
    }
    if ($null -ne $script:app -and -not $script:app.HasExited) {
        try {
            $visible = Get-PaletteWindow
            if ($visible -ne [IntPtr]::Zero -and [LatencyWin32]::ForegroundOwner() -eq [uint32]$script:appPid) {
                [LatencyWin32]::SendKeyTap(0x1B, [uint32]$script:appPid, [uint32]0, 'cleanup Escape')
                [Threading.Thread]::Sleep(100)
            }
        } catch {}
    }
    if ($null -ne $script:app) {
        try {
            if (-not $script:app.HasExited) {
                $script:app.Kill()
                [void]$script:app.WaitForExit(4000)
            }
        } catch {}
        try { $script:app.Dispose() } catch {}
    }
    if ($null -ne $script:fixture) {
        try { $script:fixture.Close(); $script:fixture.Dispose() } catch {}
    }
    if ($cursorCaptured) {
        try { [void][LatencyWin32]::SetCursorPos($oldCursor.X, $oldCursor.Y) } catch {}
    }
    if ($oldForeground -ne [IntPtr]::Zero -and [LatencyWin32]::IsWindow($oldForeground)) {
        try {
            if ([LatencyWin32]::Owner($oldForeground) -eq $oldForegroundPid) {
                [void][LatencyWin32]::FocusWindow($oldForeground)
            }
        } catch {}
    }
    try { [void][LatencyWin32]::SetThreadDpiAwarenessContext($oldDpi) } catch {}
    try { Save-Metadata } catch {}
}

if ($null -ne $failure) { throw $failure }
Write-Output "Wrote metadata: $(Join-Path $outputPath 'trials.json')"
Write-Output "Traces: $($envInfo.TracesDir)"
Write-Output "Geometry: $($envInfo.GeometryDir)"
