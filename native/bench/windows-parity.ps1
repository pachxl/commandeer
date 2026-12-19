param(
    [Parameter(Mandatory)][string]$Reference,
    [Parameter(Mandatory)][string]$Native,
    [Parameter(Mandatory)][string]$OutputDirectory,
    [string[]]$Scenario = @(),
    [switch]$DryRun,
    [string]$ScenarioFile = '',
    [string]$ReferenceDataDirectory = (Join-Path $env:APPDATA 'dev.commandeer.gpui-reference-91a4244'),
    [string]$ReferenceLocalDataDirectory = (Join-Path $env:LOCALAPPDATA 'dev.commandeer.gpui-reference-91a4244'),
    [string]$Comparer = '',
    [ValidateRange(0, 60000)][int]$StartupDelayMs = 4000,
    [ValidateRange(100, 60000)][int]$OpenTimeoutMs = 6000,
    [ValidateRange(10, 10000)][int]$StableQuietMs = 250,
    [ValidateRange(100, 60000)][int]$StableTimeoutMs = 6000,
    [ValidateRange(0, 200)][int]$InputDelayMs = 12,
    [ValidateRange(0, 255)][int]$CompareTolerance = 12
)

# Windows GPUI visual + behavioural parity harness.
# Launches the archived reference build and the native GPUI build one at a time,
# each with an identical generated synthetic profile, drives both through
# native/bench/parity-scenarios.json, captures palette frames, and invokes the
# standalone comparer. Requires an interactive Windows desktop.
# -DryRun only generates the synthetic profiles/fixtures, validates scenarios
# and writes the planned step list; it never launches an app, sends input,
# moves the cursor or changes foreground.

$ErrorActionPreference = 'Stop'
if ([string]::IsNullOrWhiteSpace($ScenarioFile)) { $ScenarioFile = Join-Path $PSScriptRoot 'parity-scenarios.json' }
if ([string]::IsNullOrWhiteSpace($Comparer)) { $Comparer = Join-Path $PSScriptRoot 'parity-compare.ps1' }

function Get-PropertyValue($Object, [string]$Name, $Default = $null) {
    if ($null -eq $Object) { return $Default }
    $properties = $Object.PSObject.Properties.Name
    if ($properties -contains $Name) { return $Object.$Name }
    return $Default
}

function Get-StepAction($Step) {
    $action = Get-PropertyValue $Step 'action' $null
    if ($null -eq $action) { $action = Get-PropertyValue $Step 'type' $null }
    return [string]$action
}

function Assert-MaskList($Masks, [string]$Context) {
    $clean = New-Object System.Collections.Generic.List[object]
    foreach ($mask in @($Masks)) {
        if ($null -eq $mask) { continue }
        foreach ($field in @('x', 'y', 'width', 'height')) {
            $value = Get-PropertyValue $mask $field $null
            if ($null -eq $value -or -not ($value -is [int] -or $value -is [long] -or $value -is [double] -or $value -is [decimal])) {
                throw "Mask in $Context is missing numeric '$field'."
            }
        }
        $x = [int]$mask.x
        $y = [int]$mask.y
        $width = [int]$mask.width
        $height = [int]$mask.height
        if ($x -lt 0 -or $y -lt 0 -or $width -le 0 -or $height -le 0) {
            throw "Mask in $Context has invalid geometry ($x,$y,$width,$height)."
        }
        $clean.Add([ordered]@{
            x = $x
            y = $y
            width = $width
            height = $height
            reason = [string](Get-PropertyValue $mask 'reason' 'mask')
        })
    }
    return $clean.ToArray()
}

function Test-ScenarioFile($Root) {
    $scenarios = @(Get-PropertyValue $Root 'scenarios' @())
    if ($scenarios.Count -eq 0) { throw 'Scenario file has no scenarios.' }
    $names = New-Object System.Collections.Generic.HashSet[string]([StringComparer]::OrdinalIgnoreCase)
    $allowedActions = @('key', 'text', 'replace', 'waitStable', 'wait', 'capture', 'expect')
    $validated = New-Object System.Collections.Generic.List[object]
    if ($null -ne (Get-PropertyValue $Root 'defaultMasks' $null)) {
        [void](Assert-MaskList $Root.defaultMasks 'defaultMasks')
    }
    foreach ($scenarioItem in $scenarios) {
        $name = [string](Get-PropertyValue $scenarioItem 'name' '')
        if ([string]::IsNullOrWhiteSpace($name)) { throw 'Scenario is missing a name.' }
        if (-not $names.Add($name)) { throw "Duplicate scenario name '$name'." }
        $foreground = [string](Get-PropertyValue $scenarioItem 'foreground' 'fixture')
        if ($foreground -notin @('fixture', 'explorer')) { throw "Scenario '$name' has unsupported foreground '$foreground'." }
        $masks = @(Assert-MaskList (Get-PropertyValue $scenarioItem 'masks' @()) "scenario '$name'")
        $steps = @(Get-PropertyValue $scenarioItem 'steps' @())
        if ($steps.Count -eq 0) { throw "Scenario '$name' has no steps." }
        $captureNames = New-Object System.Collections.Generic.HashSet[string]([StringComparer]::OrdinalIgnoreCase)
        $stepIndex = 0
        foreach ($step in $steps) {
            $stepIndex++
            $context = "scenario '$name' step $stepIndex"
            $action = Get-StepAction $step
            if ($action -notin $allowedActions) { throw "Unsupported action '$action' in $context." }
            switch ($action) {
                'key' {
                    $chord = [string](Get-PropertyValue $step 'chord' '')
                    if ([string]::IsNullOrWhiteSpace($chord)) { throw "Missing chord in $context." }
                    $count = [int](Get-PropertyValue $step 'count' 1)
                    if ($count -lt 1 -or $count -gt 500) { throw "Invalid key count $count in $context." }
                    if ($null -ne (Get-PropertyValue $step 'guardText' $null)) {
                        $guard = [string](Get-PropertyValue $step 'guardText' '')
                        if ([string]::IsNullOrWhiteSpace($guard)) { throw "Empty guardText in $context." }
                    }
                }
                'text' {
                    if ($null -eq (Get-PropertyValue $step 'text' $null)) { throw "Missing text in $context." }
                }
                'replace' {
                    if ($null -eq (Get-PropertyValue $step 'text' $null)) { throw "Missing text in $context." }
                }
                'waitStable' {
                    foreach ($field in @('quietMs', 'timeoutMs', 'minMs')) {
                        $value = Get-PropertyValue $step $field $null
                        if ($null -ne $value -and [int]$value -lt 0) { throw "Negative $field in $context." }
                    }
                }
                'wait' {
                    $ms = [int](Get-PropertyValue $step 'ms' -1)
                    if ($ms -lt 0 -or $ms -gt 60000) { throw "Invalid wait ms in $context." }
                }
                'capture' {
                    $captureName = [string](Get-PropertyValue $step 'name' '')
                    if ([string]::IsNullOrWhiteSpace($captureName)) { throw "Missing capture name in $context." }
                    if ($captureName -match '[\\/:*?"<>|]') { throw "Invalid capture name '$captureName' in $context." }
                    if (-not $captureNames.Add($captureName)) { throw "Duplicate capture '$captureName' in scenario '$name'." }
                    $stepMasks = @(Get-PropertyValue $step 'masks' @())
                    if ($stepMasks.Count -gt 0) { [void](Assert-MaskList $stepMasks $context) }
                }
                'expect' {
                    $hasExpectation = $false
                    foreach ($field in @('accessibleText', 'notAccessibleText')) {
                        $value = Get-PropertyValue $step $field $null
                        if ($null -ne $value) {
                            foreach ($item in @($value)) {
                                if ($item -isnot [string]) { throw "$field must contain strings in $context." }
                            }
                            $hasExpectation = $true
                        }
                    }
                    foreach ($field in @('fieldValue', 'fieldValueContains', 'selectedRow')) {
                        $value = Get-PropertyValue $step $field $null
                        if ($null -ne $value) {
                            if ($value -isnot [string]) { throw "$field must be a string in $context." }
                            $hasExpectation = $true
                        }
                    }
                    if ($null -ne (Get-PropertyValue $step 'rangeValue' $null)) { $hasExpectation = $true }
                    if (-not $hasExpectation) { throw "Expect step has no checks in $context." }
                }
            }
        }
        $validated.Add([pscustomobject]@{
            Scenario = $scenarioItem
            Name = $name
            Steps = $steps
            Masks = $masks
            Foreground = $foreground
        })
    }
    return $validated.ToArray()
}

function Select-ScenarioItems($Validated, [string[]]$RequestedNames) {
    if ($null -eq $RequestedNames -or $RequestedNames.Count -eq 0) { return $Validated }
    $wanted = New-Object System.Collections.Generic.List[string]
    foreach ($entry in $RequestedNames) {
        if ([string]::IsNullOrWhiteSpace($entry)) { continue }
        foreach ($part in ($entry -split '[,;]')) {
            $trimmed = $part.Trim()
            if ($trimmed) { $wanted.Add($trimmed) }
        }
    }
    if ($wanted.Count -eq 0) { return $Validated }
    $known = @($Validated | ForEach-Object { $_.Name })
    foreach ($item in $wanted) {
        if ($known -notcontains $item) {
            $matches = @($known | Where-Object { $_ -ieq $item })
            if ($matches.Count -eq 0) { throw "Unknown scenario '$item'. Known scenarios: $($known -join ', ')" }
        }
    }
    $selected = New-Object System.Collections.Generic.List[object]
    foreach ($validatedItem in $Validated) {
        foreach ($item in $wanted) {
            if ($validatedItem.Name -ieq $item) { $selected.Add($validatedItem); break }
        }
    }
    return $selected.ToArray()
}

function Write-Utf8([string]$Path, [string]$Content) {
    $directory = Split-Path -Parent $Path
    if ($directory -and -not (Test-Path -LiteralPath $directory)) {
        New-Item -ItemType Directory -Path $directory -Force | Out-Null
    }
    $utf8 = New-Object Text.UTF8Encoding $false
    [IO.File]::WriteAllText($Path, $Content, $utf8)
}

function Write-JsonFile([string]$Path, $Value) {
    Write-Utf8 $Path (ConvertTo-Json -InputObject $Value -Depth 16)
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
    Write-Utf8 (Join-Path $DataDir '.identifier-migrated-v1') "Synthetic parity profile.`n"
}

function New-Fixtures([string]$Root, [string]$OutputPath) {
    $scriptsDir = Join-Path $Root 'scripts'
    $filesDir = Join-Path $Root 'files'
    $demosDir = Join-Path $scriptsDir 'Demos'
    $nestedFilesDir = Join-Path $filesDir 'nested'
    New-Item -ItemType Directory -Path $DemosDir, $nestedFilesDir -Force | Out-Null

    Write-Utf8 (Join-Path $scriptsDir 'inline-status.ps1') @'
# @vicinae.title Inline Status
# @vicinae.description Synthetic inline status
# @vicinae.mode inline
# @vicinae.refreshTime 1h
# @vicinae.keywords ["synthetic", "inline"]
Write-Output 'synthetic-inline-ok'
'@
    Write-Utf8 (Join-Path $scriptsDir 'inline-failure.ps1') @'
# @vicinae.title Inline Failure
# @vicinae.description Synthetic inline failure
# @vicinae.mode inline
# @vicinae.refreshTime 1h
# @vicinae.keywords ["synthetic", "inline"]
[Console]::Error.WriteLine('synthetic-script-error')
exit 1
'@
    Write-Utf8 (Join-Path $scriptsDir 'form-script.ps1') @'
# @vicinae.title Form Script
# @vicinae.description Synthetic script with argument metadata
# @vicinae.mode compact
# @vicinae.argument1 {"type":"text","placeholder":"Name","required":true}
# @vicinae.argument2 {"type":"dropdown","placeholder":"Style","data":[{"title":"Friendly","value":"friendly"},{"title":"Formal","value":"formal"}]}
# @vicinae.keywords ["synthetic", "form", "script"]
Write-Output 'synthetic-form-ok'
'@
    Write-Utf8 (Join-Path $scriptsDir 'long-script.ps1') @'
# @vicinae.title Synthetic Extraordinarily Long Script Name For Truncation Verification
# @vicinae.description A deliberately long synthetic description that should truncate cleanly inside a narrow palette row
# @vicinae.keywords ["synthetic", "truncation"]
Write-Output 'synthetic-long-ok'
'@
    Write-Utf8 (Join-Path $demosDir 'demo-greeting.ps1') @'
# @vicinae.title Demo Greeting
# @vicinae.description Synthetic folder script
# @vicinae.keywords ["demo", "synthetic"]
Write-Output 'synthetic-demo-ok'
'@

    Write-Utf8 (Join-Path $filesDir 'synthetic-alpha.txt') "Synthetic alpha fixture file.`n"
    Write-Utf8 (Join-Path $filesDir 'synthetic-beta.txt') "Synthetic beta fixture file.`n"
    Write-Utf8 (Join-Path $nestedFilesDir 'synthetic-gamma.txt') "Synthetic gamma fixture file.`n"
    Write-Utf8 (Join-Path $filesDir 'Synthetic Extraordinarily Long File Name For Truncation Verification In The Palette.txt') "Synthetic long-name fixture file.`n"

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
        [ordered]@{ id = 'synthetic-note-1'; title = 'Synthetic Note'; content = "Synthetic note body for parity capture.`nSecond line." }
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
        FilesDir = $filesDir
        Config = $config
        Quicklinks = $quicklinks
        Notes = $notes
        Overrides = $overrides
        Rates = $rates
        Theme = $theme
    }
}

function ConvertFrom-FileUrl([string]$Url) {
    if ([string]::IsNullOrWhiteSpace($Url) -or -not $Url.StartsWith('file://', [StringComparison]::OrdinalIgnoreCase)) { return $null }
    $rest = $Url.Substring(7)
    $decoded = [Uri]::UnescapeDataString($rest)
    if ($decoded.StartsWith('/')) { $decoded = $decoded.Substring(1) }
    return $decoded.Replace('/', '\')
}

function Normalize-PathForCompare([string]$Path) {
    if ([string]::IsNullOrWhiteSpace($Path)) { return '' }
    try { return [IO.Path]::GetFullPath($Path).TrimEnd('\').ToLowerInvariant() }
    catch { return $Path.TrimEnd('\').ToLowerInvariant() }
}

# --- Native helpers ---------------------------------------------------------

function Initialize-Win32Helpers {
    Add-Type -AssemblyName System.Windows.Forms, System.Drawing, UIAutomationClient, UIAutomationTypes
    if (-not ('ParityWin32' -as [type])) {
        Add-Type -TypeDefinition @'
using System;
using System.Collections.Generic;
using System.Runtime.InteropServices;
using System.Text;

public static class ParityWin32 {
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

    private delegate bool EnumWindowsProc(IntPtr window, IntPtr state);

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
    [DllImport("user32.dll")] public static extern uint GetDpiForWindow(IntPtr window);
    [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr window, out Rect rectangle);
    [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr window);
    [DllImport("user32.dll")] public static extern bool BringWindowToTop(IntPtr window);
    [DllImport("user32.dll")] public static extern IntPtr SetFocus(IntPtr window);
    [DllImport("user32.dll")] public static extern bool AttachThreadInput(uint idAttach, uint idAttachTo, bool attach);
    [DllImport("user32.dll")] public static extern bool ShowWindow(IntPtr window, int command);
    [DllImport("user32.dll")] public static extern void SwitchToThisWindow(IntPtr window, bool altTab);
    [DllImport("user32.dll")] public static extern bool PostMessage(IntPtr window, uint message, IntPtr wParam, IntPtr lParam);
    [DllImport("user32.dll")] public static extern void mouse_event(uint flags, uint x, uint y, uint data, IntPtr extra);
    [DllImport("user32.dll", CharSet = CharSet.Unicode, EntryPoint = "MapVirtualKeyW")]
    private static extern uint MapVirtualKey(uint code, uint mapType);
    [DllImport("user32.dll", SetLastError = true)]
    private static extern uint SendInput(uint count, INPUT[] inputs, int size);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] private static extern int GetClassName(IntPtr window, StringBuilder buffer, int capacity);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] private static extern int GetWindowText(IntPtr window, StringBuilder buffer, int capacity);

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

    public static void SendChord(ushort[] vks) {
        List<INPUT> events = new List<INPUT>();
        for (int i = 0; i < vks.Length; i++) { events.Add(VirtualKey(vks[i], false)); }
        for (int i = vks.Length - 1; i >= 0; i--) { events.Add(VirtualKey(vks[i], true)); }
        SendAll(events);
    }

    public static void SendText(string text) {
        List<INPUT> events = new List<INPUT>();
        for (int i = 0; i < text.Length; i++) {
            events.Add(UnicodeUnit(text[i], false));
            events.Add(UnicodeUnit(text[i], true));
        }
        SendAll(events);
    }

    public static uint Owner(IntPtr window) {
        uint process;
        GetWindowThreadProcessId(window, out process);
        return process;
    }

    public static uint ForegroundPid() {
        return Owner(GetForegroundWindow());
    }

    public static bool ForegroundOwnedBy(uint processId) {
        return Owner(GetForegroundWindow()) == processId;
    }

    public static IntPtr[] AllWindows(uint processId) {
        List<IntPtr> windows = new List<IntPtr>();
        EnumWindows(delegate(IntPtr window, IntPtr state) {
            if (Owner(window) == processId) { windows.Add(window); }
            return true;
        }, IntPtr.Zero);
        return windows.ToArray();
    }

    public static IntPtr[] VisibleWindows(uint processId) {
        List<IntPtr> windows = new List<IntPtr>();
        EnumWindows(delegate(IntPtr window, IntPtr state) {
            if (Owner(window) == processId && IsWindowVisible(window)) { windows.Add(window); }
            return true;
        }, IntPtr.Zero);
        return windows.ToArray();
    }

    public static bool TryGetRect(IntPtr window, out Rect rectangle) {
        return GetWindowRect(window, out rectangle);
    }

    public static string DescribeWindows(uint processId) {
        List<string> rows = new List<string>();
        EnumWindows(delegate(IntPtr window, IntPtr state) {
            if (Owner(window) == processId) {
                StringBuilder className = new StringBuilder(256);
                GetClassName(window, className, className.Capacity);
                StringBuilder title = new StringBuilder(256);
                GetWindowText(window, title, title.Capacity);
                Rect rect;
                GetWindowRect(window, out rect);
                rows.Add(
                    "hwnd=0x" + window.ToInt64().ToString("X") +
                    " visible=" + (IsWindowVisible(window) ? "true" : "false") +
                    " rect=" + rect.Left + "," + rect.Top + "," + rect.Right + "," + rect.Bottom +
                    " class='" + className + "' title='" + title + "'"
                );
            }
            return true;
        }, IntPtr.Zero);
        return string.Join("; ", rows.ToArray());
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

    public static bool PostClose(IntPtr window) {
        return PostMessage(window, 0x0010, IntPtr.Zero, IntPtr.Zero);
    }
}
'@
    }
}

function Convert-ChordToVirtualKeys([string]$Chord) {
    $parts = $Chord -split '\+'
    $vks = New-Object System.Collections.Generic.List[ushort]
    foreach ($raw in $parts) {
        $part = $raw.Trim()
        if (-not $part) { continue }
        $lower = $part.ToLowerInvariant()
        if ($lower -eq 'ctrl' -or $lower -eq 'control') { $vks.Add(0x11); continue }
        if ($lower -eq 'shift') { $vks.Add(0x10); continue }
        if ($lower -eq 'alt') { $vks.Add(0x12); continue }
        if ($lower -eq 'win' -or $lower -eq 'meta') { $vks.Add(0x5B); continue }
        if ($lower -eq 'escape' -or $lower -eq 'esc') { $vks.Add(0x1B); continue }
        if ($lower -eq 'enter' -or $lower -eq 'return') { $vks.Add(0x0D); continue }
        if ($lower -eq 'tab') { $vks.Add(0x09); continue }
        if ($lower -eq 'backspace') { $vks.Add(0x08); continue }
        if ($lower -eq 'delete') { $vks.Add(0x2E); continue }
        if ($lower -eq 'space' -or $lower -eq ' ') { $vks.Add(0x20); continue }
        if ($lower -eq 'arrowleft' -or $lower -eq 'left') { $vks.Add(0x25); continue }
        if ($lower -eq 'arrowup' -or $lower -eq 'up') { $vks.Add(0x26); continue }
        if ($lower -eq 'arrowright' -or $lower -eq 'right') { $vks.Add(0x27); continue }
        if ($lower -eq 'arrowdown' -or $lower -eq 'down') { $vks.Add(0x28); continue }
        if ($lower -eq 'home') { $vks.Add(0x24); continue }
        if ($lower -eq 'end') { $vks.Add(0x23); continue }
        if ($lower -eq 'pageup') { $vks.Add(0x21); continue }
        if ($lower -eq 'pagedown') { $vks.Add(0x22); continue }
        if ($lower -eq 'insert') { $vks.Add(0x2D); continue }
        if ($lower -match '^f([1-9]|1[0-2])$') {
            $number = [int]$Matches[1]
            $vks.Add([uint16](0x6F + $number))
            continue
        }
        if ($part.Length -eq 1) {
            $code = [int][char]$part.ToUpperInvariant()[0]
            if (($code -ge 65 -and $code -le 90) -or ($code -ge 48 -and $code -le 57)) {
                $vks.Add([uint16]$code)
                continue
            }
            if ($part -eq ',') { $vks.Add(0xBC); continue }
            if ($part -eq '.') { $vks.Add(0xBE); continue }
            if ($part -eq '/') { $vks.Add(0xBF); continue }
            if ($part -eq ';') { $vks.Add(0xBA); continue }
            if ($part -eq '-') { $vks.Add(0xBD); continue }
        }
        throw "Unsupported chord key '$part' in '$Chord'."
    }
    if ($vks.Count -eq 0) { throw "Chord '$Chord' has no keys." }
    return $vks.ToArray()
}

function Send-Chord([string]$Chord, [int]$Count = 1, [int]$IntervalMs = 0) {
    $vks = Convert-ChordToVirtualKeys $Chord
    for ($index = 0; $index -lt $Count; $index++) {
        [ParityWin32]::SendChord($vks)
        if ($IntervalMs -gt 0 -and $index -lt ($Count - 1)) {
            Start-Sleep -Milliseconds $IntervalMs
        }
    }
}

function Send-UnicodeText([string]$Text, [int]$DelayMs = 0) {
    if ([string]::IsNullOrEmpty($Text)) { return }
    foreach ($character in $Text.ToCharArray()) {
        [ParityWin32]::SendText([string]$character)
        if ($DelayMs -gt 0) { Start-Sleep -Milliseconds $DelayMs }
    }
}

function Send-ReplaceText([string]$Text, [int]$DelayMs = 0) {
    Send-Chord 'Ctrl+A' 1 0
    Start-Sleep -Milliseconds 25
    if ([string]::IsNullOrEmpty($Text)) {
        Send-Chord 'Backspace' 1 0
    } else {
        Send-UnicodeText $Text $DelayMs
    }
}

function Wait-FixtureForeground([int]$TimeoutMs) {
    $timer = [Diagnostics.Stopwatch]::StartNew()
    do {
        if ([ParityWin32]::Owner([ParityWin32]::GetForegroundWindow()) -eq [uint32]$PID) { return $true }
        [Windows.Forms.Application]::DoEvents()
        [Threading.Thread]::Yield() | Out-Null
    } while ($timer.ElapsedMilliseconds -lt $TimeoutMs)
    return $false
}

function Ensure-FixtureForeground($Form) {
    if ([ParityWin32]::Owner([ParityWin32]::GetForegroundWindow()) -eq [uint32]$PID) { return }
    $Form.Activate()
    [Windows.Forms.Application]::DoEvents()
    if ([ParityWin32]::Owner([ParityWin32]::GetForegroundWindow()) -ne [uint32]$PID) {
        $point = New-Object ParityWin32+Point
        $point.X = $Form.Left + [int]($Form.Width / 2)
        $point.Y = $Form.Top + [int]($Form.Height / 2)
        if ([ParityWin32]::Owner([ParityWin32]::WindowFromPoint($point)) -eq [uint32]$PID) {
            [void][ParityWin32]::SetCursorPos($point.X, $point.Y)
            [ParityWin32]::Click()
            [Windows.Forms.Application]::DoEvents()
        }
    }
    if (-not (Wait-FixtureForeground 2000)) { throw 'The fixture could not take foreground.' }
}

function Wait-PaletteForeground([int]$ProcessId, $AppProcess, [int]$TimeoutMs) {
    $timer = [Diagnostics.Stopwatch]::StartNew()
    do {
        if ($null -ne $AppProcess -and $AppProcess.HasExited) { return [IntPtr]::Zero }
        $window = [ParityWin32]::GetForegroundWindow()
        if ([ParityWin32]::Owner($window) -eq [uint32]$ProcessId -and [ParityWin32]::IsWindowVisible($window)) {
            return $window
        }
        [Windows.Forms.Application]::DoEvents()
        [Threading.Thread]::Yield() | Out-Null
    } while ($timer.ElapsedMilliseconds -lt $TimeoutMs)
    return [IntPtr]::Zero
}

function Get-VisiblePaletteWindow([int]$ProcessId) {
    $windows = [ParityWin32]::VisibleWindows([uint32]$ProcessId)
    if ($windows.Length -eq 0) { return [IntPtr]::Zero }
    $best = [IntPtr]::Zero
    $bestArea = [int64]0
    foreach ($window in $windows) {
        $rect = New-Object ParityWin32+Rect
        if (-not [ParityWin32]::TryGetRect($window, [ref]$rect)) { continue }
        $area = [int64]($rect.Right - $rect.Left) * [int64]($rect.Bottom - $rect.Top)
        if ($area -gt $bestArea) {
            $bestArea = $area
            $best = $window
        }
    }
    return $best
}

function Move-DirectoryWithRetry([string]$Source, [string]$Destination) {
    for ($attempt = 0; $attempt -lt 8; $attempt++) {
        try {
            Move-Item -LiteralPath $Source -Destination $Destination -ErrorAction Stop
            return
        } catch {
            Start-Sleep -Milliseconds 200
            [Windows.Forms.Application]::DoEvents()
        }
    }
    Move-Item -LiteralPath $Source -Destination $Destination
}

function Remove-DirectoryWithRetry([string]$Path) {
    if (-not (Test-Path -LiteralPath $Path)) { return }
    for ($attempt = 0; $attempt -lt 8; $attempt++) {
        try {
            Remove-Item -LiteralPath $Path -Recurse -Force -ErrorAction Stop
            return
        } catch {
            Start-Sleep -Milliseconds 200
            [Windows.Forms.Application]::DoEvents()
        }
    }
    Remove-Item -LiteralPath $Path -Recurse -Force
}

function Hide-PaletteSafely([int]$ProcessId, $AppProcess) {
    for ($attempt = 0; $attempt -lt 8; $attempt++) {
        if ($null -ne $AppProcess -and $AppProcess.HasExited) {
            throw "Application exited with code $($AppProcess.ExitCode) while dismissing the palette."
        }
        $visible = Get-VisiblePaletteWindow $ProcessId
        if ($visible -eq [IntPtr]::Zero) { return }
        Send-Chord 'Escape' 1 0
        Start-Sleep -Milliseconds 180
        [Windows.Forms.Application]::DoEvents()
    }
    throw 'Palette did not hide after 8 Escape presses.'
}

function Read-PaletteSnapshot([IntPtr]$Window) {
    $snapshot = [pscustomobject]@{
        Available = $false
        RootName = $null
        Names = @()
        Texts = @()
        Rows = @()
        Edits = @()
        Ranges = @()
        Fingerprint = ''
    }
    try {
        $root = [Windows.Automation.AutomationElement]::FromHandle($Window)
        if ($null -eq $root) { return $snapshot }
        $snapshot.Available = $true
        try { $snapshot.RootName = [string]$root.Current.Name } catch {}
        $elements = $root.FindAll(
            [Windows.Automation.TreeScope]::Descendants,
            [Windows.Automation.Condition]::TrueCondition
        )
        $names = New-Object System.Collections.Generic.List[string]
        $texts = New-Object System.Collections.Generic.List[string]
        $rows = New-Object System.Collections.Generic.List[object]
        $edits = New-Object System.Collections.Generic.List[string]
        $ranges = New-Object System.Collections.Generic.List[object]
        foreach ($element in $elements) {
            try {
                $name = [string]$element.Current.Name
                $typeName = ''
                try { $typeName = [string]$element.Current.ControlType.ProgrammaticName } catch {}
                if (-not [string]::IsNullOrEmpty($name) -and -not $names.Contains($name)) {
                    $names.Add($name)
                }
                if ($typeName -eq 'ControlType.Text') {
                    if (-not [string]::IsNullOrEmpty($name) -and -not $texts.Contains($name)) {
                        $texts.Add($name)
                    }
                } elseif ($typeName -eq 'ControlType.ListItem') {
                    $selected = $false
                    $selectionPattern = $null
                    if ($element.TryGetCurrentPattern([Windows.Automation.SelectionItemPattern]::Pattern, [ref]$selectionPattern)) {
                        $selected = [bool]$selectionPattern.Current.IsSelected
                    }
                    $rows.Add([pscustomobject]@{ Name = $name; Selected = $selected })
                } elseif ($typeName -eq 'ControlType.Edit') {
                    $valuePattern = $null
                    if ($element.TryGetCurrentPattern([Windows.Automation.ValuePattern]::Pattern, [ref]$valuePattern)) {
                        $value = [string]$valuePattern.Current.Value
                        if (-not $edits.Contains($value)) { $edits.Add($value) }
                    }
                }
                $rangePattern = $null
                if ($element.TryGetCurrentPattern([Windows.Automation.RangeValuePattern]::Pattern, [ref]$rangePattern)) {
                    $ranges.Add([pscustomobject]@{
                        Name = $name
                        Value = [double]$rangePattern.Current.Value
                        Min = [double]$rangePattern.Current.Minimum
                        Max = [double]$rangePattern.Current.Maximum
                    })
                }
            } catch [Windows.Automation.ElementNotAvailableException] {
            } catch [System.Runtime.InteropServices.COMException] {
            }
        }
        $snapshot.Names = $names.ToArray()
        $snapshot.Texts = $texts.ToArray()
        $snapshot.Rows = $rows.ToArray()
        $snapshot.Edits = $edits.ToArray()
        $snapshot.Ranges = $ranges.ToArray()
        $fingerprintParts = New-Object System.Collections.Generic.List[string]
        $fingerprintParts.Add(('root=' + $snapshot.RootName))
        $fingerprintParts.Add(('names=' + (@($snapshot.Names) -join '|')))
        $fingerprintParts.Add(('texts=' + (@($snapshot.Texts) -join '|')))
        $fingerprintParts.Add(('rows=' + (@($snapshot.Rows | ForEach-Object { ($(if ($_.Selected) { '1:' } else { '0:' })) + $_.Name }) -join '|')))
        $fingerprintParts.Add(('edits=' + (@($snapshot.Edits) -join '|')))
        $fingerprintParts.Add(('ranges=' + (@($snapshot.Ranges | ForEach-Object { $_.Name + ':' + $_.Value }) -join '|')))
        $snapshot.Fingerprint = ($fingerprintParts -join ';')
    } catch [Windows.Automation.ElementNotAvailableException] {
        return $snapshot
    } catch [System.Runtime.InteropServices.COMException] {
        return $snapshot
    }
    return $snapshot
}

function Test-ExactAccessibleText($Snapshot, [string]$Expected) {
    if ($null -eq $Snapshot -or -not $Snapshot.Available) { return $false }
    foreach ($value in @($Snapshot.Names) + @($Snapshot.Texts) + @($Snapshot.RootName)) {
        if ($null -ne $value -and ([string]$value).Trim() -ieq $Expected.Trim()) { return $true }
    }
    return $false
}

function Test-TextContains($Snapshot, [string]$Needle) {
    if ($null -eq $Snapshot -or -not $Snapshot.Available) { return $false }
    $haystack = (@($Snapshot.Names) + @($Snapshot.Texts) + @($Snapshot.RootName)) -join "`n"
    return $haystack.IndexOf($Needle, [StringComparison]::OrdinalIgnoreCase) -ge 0
}

function Get-WindowGeometry([IntPtr]$Window) {
    $rect = New-Object ParityWin32+Rect
    if (-not [ParityWin32]::TryGetRect($Window, [ref]$rect)) {
        return [pscustomobject]@{ Available = $false }
    }
    return [pscustomobject]@{
        Available = $true
        Left = $rect.Left
        Top = $rect.Top
        Width = $rect.Right - $rect.Left
        Height = $rect.Bottom - $rect.Top
        Dpi = [ParityWin32]::GetDpiForWindow($Window)
    }
}

function Wait-Stable([IntPtr]$Window, $AppProcess, [int]$QuietMs, [int]$TimeoutMs, [int]$MinMs = 0) {
    $timer = [Diagnostics.Stopwatch]::StartNew()
    $lastFingerprint = $null
    $lastChangeMs = 0
    $lastChangeAt = $timer.ElapsedMilliseconds
    $timedOut = $true
    $lastSnapshot = $null
    while ($timer.ElapsedMilliseconds -lt $TimeoutMs) {
        if ($null -ne $AppProcess -and $AppProcess.HasExited) {
            return [pscustomobject]@{
                Stable = $false
                TimedOut = $false
                ElapsedMs = $timer.Elapsed.TotalMilliseconds
                Exited = $true
                Snapshot = $lastSnapshot
            }
        }
        $geometry = Get-WindowGeometry $Window
        $geometryKey = if ($geometry.Available) { "$($geometry.Left),$($geometry.Top),$($geometry.Width),$($geometry.Height),$($geometry.Dpi)" } else { 'missing' }
        $snapshot = Read-PaletteSnapshot $Window
        $lastSnapshot = $snapshot
        $fingerprint = $geometryKey + ';' + $snapshot.Fingerprint
        $now = $timer.ElapsedMilliseconds
        if ($fingerprint -ne $lastFingerprint) {
            $lastFingerprint = $fingerprint
            $lastChangeAt = $now
            $lastChangeMs = $now
        }
        if ($now -ge $MinMs -and ($now - $lastChangeAt) -ge $QuietMs) {
            $timedOut = $false
            break
        }
        Start-Sleep -Milliseconds 60
        [Windows.Forms.Application]::DoEvents()
    }
    return [pscustomobject]@{
        Stable = (-not $timedOut)
        TimedOut = $timedOut
        ElapsedMs = [Math]::Round($timer.Elapsed.TotalMilliseconds, 3)
        Exited = $false
        Snapshot = $lastSnapshot
    }
}

function Save-PaletteCapture([IntPtr]$Window, [string]$Path) {
    $geometry = Get-WindowGeometry $Window
    if (-not $geometry.Available -or $geometry.Width -le 0 -or $geometry.Height -le 0) {
        throw 'Palette bounds are unavailable for capture.'
    }
    $directory = Split-Path -Parent $Path
    if ($directory -and -not (Test-Path -LiteralPath $directory)) {
        New-Item -ItemType Directory -Path $directory -Force | Out-Null
    }
    $image = New-Object Drawing.Bitmap($geometry.Width, $geometry.Height)
    $graphics = [Drawing.Graphics]::FromImage($image)
    try {
        $graphics.CopyFromScreen($geometry.Left, $geometry.Top, 0, 0, $image.Size)
        $image.Save($Path, [Drawing.Imaging.ImageFormat]::Png)
    } finally {
        $graphics.Dispose()
        $image.Dispose()
    }
    return $geometry
}

function Evaluate-Expect($Step, $Snapshot, [string]$StepLabel) {
    $checks = New-Object System.Collections.Generic.List[object]
    $allPassed = $true
    foreach ($needle in @(Get-PropertyValue $Step 'accessibleText' @())) {
        $passed = Test-TextContains $Snapshot ([string]$needle)
        if (-not $passed) { $allPassed = $false }
        $checks.Add([ordered]@{ check = 'accessibleText'; expected = [string]$needle; passed = $passed })
    }
    foreach ($needle in @(Get-PropertyValue $Step 'notAccessibleText' @())) {
        $passed = -not (Test-TextContains $Snapshot ([string]$needle))
        if (-not $passed) { $allPassed = $false }
        $checks.Add([ordered]@{ check = 'notAccessibleText'; expected = [string]$needle; passed = $passed })
    }
    $fieldValue = Get-PropertyValue $Step 'fieldValue' $null
    if ($null -ne $fieldValue) {
        $edits = @($Snapshot.Edits)
        $passed = $edits -contains ([string]$fieldValue)
        if (-not $passed) { $allPassed = $false }
        $checks.Add([ordered]@{ check = 'fieldValue'; expected = [string]$fieldValue; passed = $passed; observed = $edits })
    }
    $fieldValueContains = Get-PropertyValue $Step 'fieldValueContains' $null
    if ($null -ne $fieldValueContains) {
        $passed = $false
        foreach ($editValue in @($Snapshot.Edits)) {
            if (([string]$editValue).IndexOf([string]$fieldValueContains, [StringComparison]::OrdinalIgnoreCase) -ge 0) {
                $passed = $true
                break
            }
        }
        if (-not $passed) { $allPassed = $false }
        $checks.Add([ordered]@{ check = 'fieldValueContains'; expected = [string]$fieldValueContains; passed = $passed; observed = @($Snapshot.Edits) })
    }
    $selectedRow = Get-PropertyValue $Step 'selectedRow' $null
    if ($null -ne $selectedRow) {
        $passed = @($Snapshot.Rows | Where-Object { $_.Selected -and $_.Name -ieq [string]$selectedRow }).Count -gt 0
        if (-not $passed) { $allPassed = $false }
        $checks.Add([ordered]@{ check = 'selectedRow'; expected = [string]$selectedRow; passed = $passed })
    }
    $rangeValue = Get-PropertyValue $Step 'rangeValue' $null
    if ($null -ne $rangeValue) {
        $passed = @($Snapshot.Ranges | Where-Object { [Math]::Abs([double]$_.Value - [double]$rangeValue) -lt 0.001 }).Count -gt 0
        if (-not $passed) { $allPassed = $false }
        $checks.Add([ordered]@{ check = 'rangeValue'; expected = [double]$rangeValue; passed = $passed })
    }
    if (-not $Snapshot.Available) {
        $allPassed = $false
        foreach ($check in $checks) { $check.passed = $false }
    }
    return [pscustomobject]@{
        Passed = $allPassed
        Checks = $checks.ToArray()
        ObservedSummary = [ordered]@{
            names = @($Snapshot.Names | Select-Object -First 40)
            texts = @($Snapshot.Texts | Select-Object -First 40)
            edits = @($Snapshot.Edits)
            rows = @($Snapshot.Rows | Select-Object -First 20)
        }
    }
}

function Open-ExplorerFixtureWindow([string]$Folder, [int]$TimeoutMs = 10000) {
    $shell = New-Object -ComObject Shell.Application
    $existing = New-Object System.Collections.Generic.HashSet[int64]
    foreach ($window in @($shell.Windows())) {
        try { [void]$existing.Add([int64]$window.HWND) } catch {}
    }
    Start-Process -FilePath 'explorer.exe' -ArgumentList ('"' + $Folder + '"') | Out-Null
    $timer = [Diagnostics.Stopwatch]::StartNew()
    $expected = Normalize-PathForCompare $Folder
    do {
        Start-Sleep -Milliseconds 200
        try {
            $shell = New-Object -ComObject Shell.Application
            foreach ($window in @($shell.Windows())) {
                try {
                    $hwnd = [int64]$window.HWND
                    if ($existing.Contains($hwnd)) { continue }
                    $url = [string]$window.LocationURL
                    $path = ConvertFrom-FileUrl $url
                    if ($null -eq $path) { continue }
                    if ((Normalize-PathForCompare $path) -eq $expected) {
                        return [pscustomobject]@{
                            Hwnd = [IntPtr]$hwnd
                            Window = $window
                            Folder = $Folder
                        }
                    }
                } catch {}
            }
        } catch {}
    } while ($timer.ElapsedMilliseconds -lt $TimeoutMs)
    throw "Could not open a new File Explorer window at $Folder within $TimeoutMs ms."
}

function Close-ExplorerFixtureWindow($Explorer) {
    if ($null -eq $Explorer) { return }
    try {
        if ([ParityWin32]::IsWindow($Explorer.Hwnd)) {
            [void][ParityWin32]::PostClose($Explorer.Hwnd)
            $timer = [Diagnostics.Stopwatch]::StartNew()
            while ($timer.ElapsedMilliseconds -lt 3000) {
                if (-not [ParityWin32]::IsWindow($Explorer.Hwnd)) { break }
                Start-Sleep -Milliseconds 50
                [Windows.Forms.Application]::DoEvents()
            }
        }
        if ([ParityWin32]::IsWindow($Explorer.Hwnd)) {
            try { $Explorer.Window.Quit() } catch {}
            Start-Sleep -Milliseconds 150
        }
    } catch {}
}

function Invoke-Side {
    param(
        [string]$Side,
        [string]$ExecutablePath,
        [string]$ProfileRoot,
        $Scenarios,
        $Fixture,
        [string]$OutputPath,
        $Context
    )
    $sideRecord = [ordered]@{
        Side = $Side
        Executable = $ExecutablePath
        ProfileRoot = $ProfileRoot
        ProcessId = $null
        Dpi = $null
        Scenarios = @()
        ExplorerFolder = $null
        Error = $null
        Launched = $false
    }
    $results = New-Object System.Collections.Generic.List[object]
    $app = $null
    $explorer = $null
    try {
        $startInfo = New-Object Diagnostics.ProcessStartInfo
        $startInfo.FileName = $ExecutablePath
        $startInfo.WorkingDirectory = $OutputPath
        $startInfo.UseShellExecute = $false
        $startInfo.CreateNoWindow = $true
        $startInfo.EnvironmentVariables['COMMANDEER_NO_AUTOHIDE'] = '1'
        if ($Side -eq 'native') {
            $startInfo.EnvironmentVariables['COMMANDEER_PROFILE_ROOT'] = $ProfileRoot
        }
        $app = [Diagnostics.Process]::Start($startInfo)
        $sideRecord.ProcessId = $app.Id
        $sideRecord.Launched = $true
        if ($StartupDelayMs -gt 0) { Start-Sleep -Milliseconds $StartupDelayMs }
        if ($app.HasExited) { throw "Application exited at startup with code $($app.ExitCode)." }
        Ensure-FixtureForeground $Fixture
        $Fixture.TopMost = $false
        [Windows.Forms.Application]::DoEvents()
        Ensure-FixtureForeground $Fixture

        foreach ($scenarioItem in $Scenarios) {
            $scenarioName = $scenarioItem.Name
            $scenarioRecord = [ordered]@{
                Name = $scenarioName
                Foreground = $scenarioItem.Foreground
                StartedAt = (Get-Date).ToString('o')
                Passed = $true
                ExpectationsPassed = $true
                Error = $null
                PaletteWindowHandle = $null
                OpenMs = $null
                Dpi = $null
                Steps = @()
                Captures = @()
                Expectations = @()
                ExpectationFailures = 0
            }
            $stepRecords = New-Object System.Collections.Generic.List[object]
            $captures = New-Object System.Collections.Generic.List[object]
            $expectations = New-Object System.Collections.Generic.List[object]
            try {
                if ($app.HasExited) { throw "Application exited with code $($app.ExitCode) before scenario '$scenarioName'." }
                Hide-PaletteSafely $app.Id $app
                if ($scenarioItem.Foreground -eq 'explorer') {
                    if ($null -eq $explorer) {
                        $explorer = Open-ExplorerFixtureWindow (Join-Path $Context.FixturesRoot 'files')
                        $sideRecord.ExplorerFolder = $explorer.Folder
                    }
                    if (-not [ParityWin32]::FocusWindow($explorer.Hwnd)) {
                        throw 'Could not give the synthetic Explorer window foreground.'
                    }
                } else {
                    Ensure-FixtureForeground $Fixture
                }
                $openTimer = [Diagnostics.Stopwatch]::StartNew()
                Send-Chord 'Ctrl+Space' 1 0
                $paletteWindow = Wait-PaletteForeground $app.Id $app $OpenTimeoutMs
                if ($paletteWindow -eq [IntPtr]::Zero) {
                    throw "Palette did not open in foreground within $OpenTimeoutMs ms. Windows: $([ParityWin32]::DescribeWindows([uint32]$app.Id))"
                }
                $scenarioRecord.OpenMs = [Math]::Round($openTimer.Elapsed.TotalMilliseconds, 3)
                $scenarioRecord.PaletteWindowHandle = [int64]$paletteWindow
                $geometry = Get-WindowGeometry $paletteWindow
                if ($geometry.Available) {
                    $scenarioRecord.Dpi = $geometry.Dpi
                    if ($null -eq $sideRecord.Dpi) { $sideRecord.Dpi = $geometry.Dpi }
                }
                $initialStable = Wait-Stable $paletteWindow $app $StableQuietMs ([Math]::Max($StableTimeoutMs, 6000)) 150
                $stepIndex = 0
                foreach ($step in $scenarioItem.Steps) {
                    $stepIndex++
                    $action = Get-StepAction $step
                    $stepRecord = [ordered]@{
                        Index = $stepIndex
                        Action = $action
                        Skipped = $false
                        Error = $null
                        Details = $null
                    }
                    if ($app.HasExited) { throw "Application exited with code $($app.ExitCode) at step $stepIndex." }
                    $visible = Get-VisiblePaletteWindow $app.Id
                    if ($visible -eq [IntPtr]::Zero) {
                        throw "Palette is not visible at step $stepIndex ($action)."
                    }
                    $paletteWindow = $visible
                    switch ($action) {
                        'key' {
                            $chord = [string]$step.chord
                            $count = [int](Get-PropertyValue $step 'count' 1)
                            $guard = Get-PropertyValue $step 'guardText' $null
                            if ($null -ne $guard) {
                                $snapshot = Read-PaletteSnapshot $paletteWindow
                                if (-not (Test-ExactAccessibleText $snapshot ([string]$guard))) {
                                    $stepRecord.Skipped = $true
                                    $stepRecord.Error = "guardText not present: $guard"
                                    $stepRecord.Details = [ordered]@{ chord = $chord; guardText = $guard }
                                    break
                                }
                            }
                            $interval = [int](Get-PropertyValue $step 'intervalMs' $InputDelayMs)
                            Send-Chord $chord $count $interval
                            $stepRecord.Details = [ordered]@{ chord = $chord; count = $count }
                        }
                        'text' {
                            $text = [string]$step.text
                            Send-UnicodeText $text $InputDelayMs
                            $stepRecord.Details = [ordered]@{ text = $text }
                        }
                        'replace' {
                            $text = [string]$step.text
                            Send-ReplaceText $text $InputDelayMs
                            $stepRecord.Details = [ordered]@{ text = $text }
                        }
                        'wait' {
                            $ms = [int]$step.ms
                            Start-Sleep -Milliseconds $ms
                            [Windows.Forms.Application]::DoEvents()
                            $stepRecord.Details = [ordered]@{ ms = $ms }
                        }
                        'waitStable' {
                            $quiet = [int](Get-PropertyValue $step 'quietMs' $StableQuietMs)
                            $timeout = [int](Get-PropertyValue $step 'timeoutMs' $StableTimeoutMs)
                            $minMs = [int](Get-PropertyValue $step 'minMs' 0)
                            $stable = Wait-Stable $paletteWindow $app $quiet $timeout $minMs
                            if ($stable.Exited) { throw "Application exited while waiting for a stable snapshot." }
                            $stepRecord.Details = [ordered]@{
                                stable = $stable.Stable
                                timedOut = $stable.TimedOut
                                elapsedMs = $stable.ElapsedMs
                                quietMs = $quiet
                                timeoutMs = $timeout
                            }
                        }
                        'capture' {
                            $captureName = [string]$step.name
                            $capturePath = Join-Path (Join-Path (Join-Path $OutputPath 'captures') $Side) (Join-Path $scenarioName ($captureName + '.png'))
                            $foreground = [ParityWin32]::GetForegroundWindow()
                            if ([ParityWin32]::Owner($foreground) -ne [uint32]$app.Id) {
                                throw "Palette does not own foreground before capture '$captureName' (owner pid $([ParityWin32]::Owner($foreground)), expected $($app.Id))."
                            }
                            $geometry = Save-PaletteCapture $paletteWindow $capturePath
                            $captureRecord = [ordered]@{
                                Name = $captureName
                                Path = $capturePath
                                Width = $geometry.Width
                                Height = $geometry.Height
                                Dpi = $geometry.Dpi
                                Left = $geometry.Left
                                Top = $geometry.Top
                            }
                            $captures.Add($captureRecord)
                            $stepRecord.Details = $captureRecord
                        }
                        'expect' {
                            $snapshot = Read-PaletteSnapshot $paletteWindow
                            $evaluation = Evaluate-Expect $step $snapshot "scenario '$scenarioName' step $stepIndex"
                            if (-not $evaluation.Passed) {
                                $scenarioRecord.ExpectationFailures++
                                $scenarioRecord.ExpectationsPassed = $false
                            }
                            $expectRecord = [ordered]@{
                                Step = $stepIndex
                                Passed = $evaluation.Passed
                                Checks = $evaluation.Checks
                                Observed = $(if ($evaluation.Passed) { $null } else { $evaluation.ObservedSummary })
                            }
                            $expectations.Add($expectRecord)
                            $stepRecord.Details = [ordered]@{ passed = $evaluation.Passed; checks = $evaluation.Checks }
                        }
                    }
                    $stepRecords.Add([pscustomobject]$stepRecord)
                    [Windows.Forms.Application]::DoEvents()
                }
            } catch {
                $scenarioRecord.Passed = $false
                $scenarioRecord.Error = $_.Exception.Message
            }
            $scenarioRecord.Steps = $stepRecords.ToArray()
            $scenarioRecord.Captures = $captures.ToArray()
            $scenarioRecord.Expectations = $expectations.ToArray()
            $scenarioRecord.FinishedAt = (Get-Date).ToString('o')
            $results.Add([pscustomobject]$scenarioRecord)
            $statusText = if (-not $scenarioRecord.Passed) { 'error' } elseif (-not $scenarioRecord.ExpectationsPassed) { 'diff' } else { 'ok' }
            Write-Output ("[{0}] {1}: {2}{3}" -f $Side, $scenarioName, $statusText, $(if ($scenarioRecord.Error) { ' - ' + $scenarioRecord.Error } else { '' }))
            if ($app.HasExited) { break }
        }
    } catch {
        $sideRecord.Error = $_.Exception.Message
    } finally {
        if ($null -ne $explorer) {
            Close-ExplorerFixtureWindow $explorer
            $explorer = $null
        }
        if ($null -ne $app) {
            try {
                if (-not $app.HasExited) {
                    $app.Kill()
                    [void]$app.WaitForExit(4000)
                }
            } catch {}
            try { $app.Dispose() } catch {}
        }
        $sideRecord.Scenarios = $results.ToArray()
    }
    return $sideRecord
}

# --- Main -------------------------------------------------------------------

$scenarioFilePath = (Resolve-Path -LiteralPath $ScenarioFile).Path
$scenarioRoot = [IO.File]::ReadAllText($scenarioFilePath) | ConvertFrom-Json
$validatedScenarios = @(Test-ScenarioFile $scenarioRoot)
$selectedScenarios = @(Select-ScenarioItems $validatedScenarios $Scenario)
if ($selectedScenarios.Count -eq 0) { throw 'No scenarios selected.' }
$selectedNames = @($selectedScenarios | ForEach-Object { $_.Name })

$outputPath = [IO.Path]::GetFullPath($OutputDirectory)
New-Item -ItemType Directory -Path $outputPath -Force | Out-Null
foreach ($subdirectory in @('fixtures', 'profiles', 'captures', 'differences')) {
    $candidate = Join-Path $outputPath $subdirectory
    if (Test-Path -LiteralPath $candidate) { Remove-Item -LiteralPath $candidate -Recurse -Force }
}
$fixturesRoot = Join-Path $outputPath 'fixtures'
New-Item -ItemType Directory -Path $fixturesRoot -Force | Out-Null
$context = New-Fixtures $fixturesRoot $outputPath
$context | Add-Member -NotePropertyName FixturesRoot -NotePropertyValue $fixturesRoot

$profilesRoot = Join-Path $outputPath 'profiles'
$referenceProfileBuild = Join-Path $profilesRoot 'reference'
$nativeProfileRoot = Join-Path $profilesRoot 'native'
$nativeDataDir = Join-Path (Join-Path $nativeProfileRoot 'roaming') 'dev.commandeer'
$nativeCacheDir = Join-Path (Join-Path $nativeProfileRoot 'local') 'dev.commandeer'
$nativeHomeDir = Join-Path $nativeProfileRoot 'home'
New-Item -ItemType Directory -Path $nativeCacheDir, $nativeHomeDir -Force | Out-Null
New-Item -ItemType Directory -Path (Join-Path $nativeHomeDir 'Documents') -Force | Out-Null
Write-Utf8 (Join-Path (Join-Path $nativeHomeDir 'Documents') 'synthetic-home.txt') "Synthetic home fixture.`n"
Write-ProfileData $referenceProfileBuild $context
Write-ProfileData $nativeDataDir $context

function Get-ProfileRelativeFiles([string]$BaseDir) {
    $items = @(Get-ChildItem -LiteralPath $BaseDir -Recurse -File | Sort-Object FullName) | ForEach-Object {
        $_.FullName.Substring($BaseDir.Length + 1).Replace('\', '/')
    }
    return $items
}
$referenceProfileFiles = @(Get-ProfileRelativeFiles $referenceProfileBuild)
$nativeProfileFiles = @(Get-ProfileRelativeFiles $nativeDataDir)
if (($referenceProfileFiles -join "`n") -ne ($nativeProfileFiles -join "`n")) {
    throw 'Generated reference and native profile file sets differ.'
}

if ($DryRun) {
    $referenceExecutablePath = [IO.Path]::GetFullPath($Reference)
    $nativeExecutablePath = [IO.Path]::GetFullPath($Native)
    $referenceDataPath = [IO.Path]::GetFullPath($ReferenceDataDirectory)
    $referenceLocalDataPath = [IO.Path]::GetFullPath($ReferenceLocalDataDirectory)
    $plannedScenarios = New-Object System.Collections.Generic.List[object]
    foreach ($scenarioItem in $selectedScenarios) {
        $plannedSteps = New-Object System.Collections.Generic.List[object]
        $stepNumber = 0
        foreach ($step in $scenarioItem.Steps) {
            $stepNumber++
            $entry = [ordered]@{
                index = $stepNumber
                action = Get-StepAction $step
            }
            foreach ($property in $step.PSObject.Properties) {
                if ($property.Name -ne 'action' -and $property.Name -ne 'type') {
                    $entry[$property.Name] = $property.Value
                }
            }
            $plannedSteps.Add($entry)
        }
        $plannedScenarios.Add([ordered]@{
            name = $scenarioItem.Name
            description = [string](Get-PropertyValue $scenarioItem.Scenario 'description' '')
            foreground = $scenarioItem.Foreground
            masks = $scenarioItem.Masks
            steps = $plannedSteps.ToArray()
        })
    }
    $report = [ordered]@{
        Harness = 'native/bench/windows-parity.ps1'
        Mode = 'dry-run'
        GeneratedAt = (Get-Date).ToString('o')
        OutputDirectory = $outputPath
        ScenarioFile = $scenarioFilePath
        SelectedScenarios = $selectedNames
        ReferenceExecutable = $referenceExecutablePath
        NativeExecutable = $nativeExecutablePath
        ReferenceDataDirectory = $referenceDataPath
        ReferenceLocalDataDirectory = $referenceLocalDataPath
        NativeProfileRoot = $nativeProfileRoot
        Fixtures = [ordered]@{
            Root = $fixturesRoot
            Scripts = $context.ScriptsDir
            Files = $context.FilesDir
        }
        GeneratedProfiles = [ordered]@{
            Reference = [ordered]@{
                DataDirectory = $referenceProfileBuild
                InstallTarget = $referenceDataPath
                Files = $referenceProfileFiles
            }
            Native = [ordered]@{
                ProfileRoot = $nativeProfileRoot
                DataDirectory = $nativeDataDir
                Files = $nativeProfileFiles
            }
        }
        ProfileSummary = [ordered]@{
            Config = $context.Config
            Quicklinks = @($context.Quicklinks | ForEach-Object { $_.id })
            Notes = @($context.Notes | ForEach-Object { $_.id })
            Overrides = @($context.Overrides.Keys)
            Themes = @($context.Theme.name)
            RatesBase = $context.Rates.base
            RatesDate = $context.Rates.date
        }
        PlannedLaunch = @(
            [ordered]@{
                Side = 'reference'
                Executable = $referenceExecutablePath
                Environment = @{ COMMANDEER_NO_AUTOHIDE = '1' }
                ProfileInstall = 'swap generated profiles/reference into ReferenceDataDirectory and start with empty ReferenceLocalDataDirectory, both with backup/restore'
            },
            [ordered]@{
                Side = 'native'
                Executable = $nativeExecutablePath
                Environment = @{ COMMANDEER_NO_AUTOHIDE = '1'; COMMANDEER_PROFILE_ROOT = $nativeProfileRoot }
                ProfileInstall = 'isolated COMMANDEER_PROFILE_ROOT (profiles/native)'
            }
        )
        PlannedScenarios = $plannedScenarios.ToArray()
        PlannedComparison = [ordered]@{
            Comparer = $Comparer
            ReferenceDirectory = (Join-Path $outputPath 'captures\reference')
            NativeDirectory = (Join-Path $outputPath 'captures\native')
            OutputDirectory = $outputPath
            Tolerance = $CompareTolerance
            Scenario = $selectedNames
        }
        Validation = [ordered]@{
            Ok = $true
            ScenarioCount = $selectedScenarios.Count
            StepCount = @($selectedScenarios | ForEach-Object { $_.Steps }).Count
            MasksValid = $true
            DryRunLaunchedApplications = $false
            InputSent = $false
        }
    }
    Write-JsonFile (Join-Path $outputPath 'report.json') $report
    Write-Output "Dry run report: $(Join-Path $outputPath 'report.json')"
    Write-Output "Generated fixtures: $fixturesRoot"
    Write-Output "Generated profiles: $referenceProfileBuild, $nativeDataDir"
    Write-Output "Scenarios ($($selectedScenarios.Count)): $($selectedNames -join ', ')"
    foreach ($scenarioItem in $selectedScenarios) {
        Write-Output "  $($scenarioItem.Name) [$($scenarioItem.Foreground)]: $($scenarioItem.Steps.Count) steps"
    }
    return
}

$referenceExecutablePath = (Resolve-Path -LiteralPath $Reference).Path
$nativeExecutablePath = (Resolve-Path -LiteralPath $Native).Path
if (-not (Test-Path -LiteralPath $referenceExecutablePath -PathType Leaf)) { throw "Reference executable not found: $Reference" }
if (-not (Test-Path -LiteralPath $nativeExecutablePath -PathType Leaf)) { throw "Native executable not found: $Native" }
$referenceDataPath = [IO.Path]::GetFullPath($ReferenceDataDirectory)
if ([IO.Path]::GetFileName($referenceDataPath.TrimEnd('\')) -ieq 'dev.commandeer') {
    throw "Refusing to replace the production dev.commandeer profile at $referenceDataPath. Point -ReferenceDataDirectory at the isolated reference build profile."
}
$referenceLocalDataPath = [IO.Path]::GetFullPath($ReferenceLocalDataDirectory)
if ([IO.Path]::GetFileName($referenceLocalDataPath.TrimEnd('\')) -ieq 'dev.commandeer') {
    throw "Refusing to replace the production dev.commandeer local data at $referenceLocalDataPath. Point -ReferenceLocalDataDirectory at the isolated reference build profile."
}
if (-not (Test-Path -LiteralPath $Comparer -PathType Leaf)) { throw "Comparer not found: $Comparer" }

$processNames = New-Object System.Collections.Generic.HashSet[string]([StringComparer]::OrdinalIgnoreCase)
foreach ($name in @('commandeer', 'commandeer-gpui', [IO.Path]::GetFileNameWithoutExtension($referenceExecutablePath), [IO.Path]::GetFileNameWithoutExtension($nativeExecutablePath))) {
    if (-not [string]::IsNullOrWhiteSpace($name)) { [void]$processNames.Add($name) }
}
$existingInstances = @()
foreach ($processName in $processNames) {
    $existingInstances += @(Get-Process -Name $processName -ErrorAction SilentlyContinue)
}
if ($existingInstances.Count -gt 0) {
    $ids = @($existingInstances | ForEach-Object { "$($_.ProcessName):$($_.Id)" } | Sort-Object -Unique) -join ', '
    throw "Close other Commandeer instances before running the parity harness ($ids)."
}

Initialize-Win32Helpers
$oldDpi = [ParityWin32]::SetThreadDpiAwarenessContext([IntPtr](-4))
$oldCursor = New-Object ParityWin32+Point
$cursorCaptured = [ParityWin32]::GetCursorPos([ref]$oldCursor)
$oldForeground = [ParityWin32]::GetForegroundWindow()
$oldForegroundPid = [uint32]0
if ($oldForeground -ne [IntPtr]::Zero) { $oldForegroundPid = [ParityWin32]::Owner($oldForeground) }

$fixture = $null
$referenceBackupPath = Join-Path $profilesRoot 'reference-backup'
$referenceLocalBackupPath = Join-Path $profilesRoot 'reference-local-backup'
$referenceHadOriginal = $false
$referenceLocalHadOriginal = $false
$referenceInstalled = $false
$referenceLocalInstalled = $false
$sideRecords = New-Object System.Collections.Generic.List[object]
$failure = $null

try {
    $fixture = New-Object Windows.Forms.Form
    $fixture.Text = 'Commandeer parity fixture'
    $fixture.FormBorderStyle = [Windows.Forms.FormBorderStyle]::None
    $fixture.StartPosition = [Windows.Forms.FormStartPosition]::Manual
    $fixture.TopMost = $true
    $fixture.ShowInTaskbar = $false
    $screen = [Windows.Forms.Screen]::FromPoint((New-Object Drawing.Point($oldCursor.X, $oldCursor.Y)))
    $fixture.Bounds = $screen.WorkingArea
    $fixture.BackColor = [Drawing.Color]::FromArgb(46, 52, 68)
    $fixture.Show()
    $fixture.Activate()
    [Windows.Forms.Application]::DoEvents()
    Ensure-FixtureForeground $fixture

    # Reference side: swap generated profile into the isolated reference app-data dir.
    if (Test-Path -LiteralPath $referenceDataPath) {
        Move-DirectoryWithRetry $referenceDataPath $referenceBackupPath
        $referenceHadOriginal = $true
    }
    New-Item -ItemType Directory -Path $referenceDataPath -Force | Out-Null
    Copy-Item -Path (Join-Path $referenceProfileBuild '*') -Destination $referenceDataPath -Recurse -Force
    $referenceInstalled = $true
    if (Test-Path -LiteralPath $referenceLocalDataPath) {
        Move-DirectoryWithRetry $referenceLocalDataPath $referenceLocalBackupPath
        $referenceLocalHadOriginal = $true
    }
    New-Item -ItemType Directory -Path $referenceLocalDataPath -Force | Out-Null
    $referenceLocalInstalled = $true
    try {
        $refRecord = Invoke-Side -Side 'reference' -ExecutablePath $referenceExecutablePath -ProfileRoot $referenceDataPath -Scenarios $selectedScenarios -Fixture $fixture -OutputPath $outputPath -Context $context
        $sideRecords.Add($refRecord)
    } finally {
        if ($referenceLocalInstalled) {
            if (Test-Path -LiteralPath $referenceLocalDataPath) {
                Remove-DirectoryWithRetry $referenceLocalDataPath
            }
            if ($referenceLocalHadOriginal -and (Test-Path -LiteralPath $referenceLocalBackupPath)) {
                Move-DirectoryWithRetry $referenceLocalBackupPath $referenceLocalDataPath
                $referenceLocalHadOriginal = $false
            }
            $referenceLocalInstalled = $false
        }
        if ($referenceInstalled) {
            if (Test-Path -LiteralPath $referenceDataPath) {
                Remove-DirectoryWithRetry $referenceDataPath
            }
            if ($referenceHadOriginal -and (Test-Path -LiteralPath $referenceBackupPath)) {
                Move-DirectoryWithRetry $referenceBackupPath $referenceDataPath
                $referenceHadOriginal = $false
            }
            $referenceInstalled = $false
        }
    }

    Ensure-FixtureForeground $fixture
    $nativeRecord = Invoke-Side -Side 'native' -ExecutablePath $nativeExecutablePath -ProfileRoot $nativeProfileRoot -Scenarios $selectedScenarios -Fixture $fixture -OutputPath $outputPath -Context $context
    $sideRecords.Add($nativeRecord)
} catch {
    $failure = $_
} finally {
    if ($referenceLocalInstalled) {
        try {
            if (Test-Path -LiteralPath $referenceLocalDataPath) { Remove-DirectoryWithRetry $referenceLocalDataPath }
            if ($referenceLocalHadOriginal -and (Test-Path -LiteralPath $referenceLocalBackupPath)) {
                Move-DirectoryWithRetry $referenceLocalBackupPath $referenceLocalDataPath
            }
        } catch {
            if ($null -eq $failure) { $failure = $_ }
        }
    }
    if ($referenceInstalled) {
        try {
            if (Test-Path -LiteralPath $referenceDataPath) { Remove-DirectoryWithRetry $referenceDataPath }
            if ($referenceHadOriginal -and (Test-Path -LiteralPath $referenceBackupPath)) {
                Move-DirectoryWithRetry $referenceBackupPath $referenceDataPath
            }
        } catch {
            if ($null -eq $failure) { $failure = $_ }
        }
    }
    if ($null -ne $fixture) {
        try { $fixture.Close(); $fixture.Dispose() } catch {}
    }
    if ($cursorCaptured) {
        try { [void][ParityWin32]::SetCursorPos($oldCursor.X, $oldCursor.Y) } catch {}
    }
    if ($oldForeground -ne [IntPtr]::Zero -and [ParityWin32]::IsWindow($oldForeground)) {
        try {
            if ([ParityWin32]::Owner($oldForeground) -eq $oldForegroundPid) {
                [void][ParityWin32]::FocusWindow($oldForeground)
            }
        } catch {}
    }
    try { [void][ParityWin32]::SetThreadDpiAwarenessContext($oldDpi) } catch {}
}

$compareError = $null
$compareReport = $null
try {
    $compareArguments = @{
        ReferenceDirectory = (Join-Path $outputPath 'captures\reference')
        NativeDirectory = (Join-Path $outputPath 'captures\native')
        ScenarioFile = $scenarioFilePath
        OutputDirectory = $outputPath
        Tolerance = $CompareTolerance
        Scenario = $selectedNames
    }
    $compareOutput = & $Comparer @compareArguments 2>&1
    foreach ($line in @($compareOutput)) { Write-Output ([string]$line) }
    $comparisonPath = Join-Path $outputPath 'comparison-report.json'
    if (Test-Path -LiteralPath $comparisonPath) {
        $compareReport = [IO.File]::ReadAllText($comparisonPath) | ConvertFrom-Json
    } else {
        $compareError = 'Comparer did not write comparison-report.json.'
    }
} catch {
    $compareError = $_.Exception.Message
}

$report = [ordered]@{
    Harness = 'native/bench/windows-parity.ps1'
    Mode = 'run'
    GeneratedAt = (Get-Date).ToString('o')
    FinishedAt = (Get-Date).ToString('o')
    OutputDirectory = $outputPath
    ScenarioFile = $scenarioFilePath
    SelectedScenarios = $selectedNames
    ReferenceExecutable = $referenceExecutablePath
    NativeExecutable = $nativeExecutablePath
    ReferenceDataDirectory = $referenceDataPath
    ReferenceLocalDataDirectory = $referenceLocalDataPath
    NativeProfileRoot = $nativeProfileRoot
    Fixtures = [ordered]@{
        Root = $fixturesRoot
        Scripts = $context.ScriptsDir
        Files = $context.FilesDir
    }
    ProfileSummary = [ordered]@{
        Config = $context.Config
        Quicklinks = @($context.Quicklinks | ForEach-Object { $_.id })
        Notes = @($context.Notes | ForEach-Object { $_.id })
        Overrides = @($context.Overrides.Keys)
        Themes = @($context.Theme.name)
        RatesBase = $context.Rates.base
        RatesDate = $context.Rates.date
    }
    Sides = $sideRecords.ToArray()
    Comparison = $(if ($null -ne $compareReport) { $compareReport.Summary } else { $null })
    ComparisonReport = (Join-Path $outputPath 'comparison-report.json')
    HtmlReport = (Join-Path $outputPath 'comparison-report.html')
    ComparisonError = $compareError
    Error = $(if ($null -ne $failure) { $failure.Exception.Message } else { $null })
}
Write-JsonFile (Join-Path $outputPath 'report.json') $report
Write-Output "Report: $(Join-Path $outputPath 'report.json')"
if ($null -ne $compareReport) {
    Write-Output ("Comparison: {0} pairs, {1} missing, {2} different, max {3}%" -f $compareReport.Summary.CapturePairs, $compareReport.Summary.MissingPairs, $compareReport.Summary.DifferentPairs, $compareReport.Summary.MaxDifferingPercent)
}
if ($null -ne $failure) { throw $failure }
if ($null -ne $compareError) { throw "Comparison failed: $compareError" }
