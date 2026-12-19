param(
    [Parameter(Mandatory)][string]$Executable,
    [string]$OutputDirectory,
    [ValidateRange(0, 60000)][int]$StartupDelayMs = 4000,
    [ValidateRange(500, 60000)][int]$OpenTimeoutMs = 6000,
    [ValidateRange(500, 30000)][int]$HideTimeoutMs = 3000,
    [ValidateRange(1000, 30000)][int]$ExitTimeoutMs = 12000,
    [ValidateRange(500, 30000)][int]$AccessibleTimeoutMs = 6000
)

# Synthetic Windows single-instance and launch-routing smoke harness.
# Uses a random temporary COMMANDEER_PROFILE_ROOT, actual second processes, and
# UIA/window observations. It never sends Enter, never touches the clipboard,
# registry, photo directory or shell protocol, and never launches an app.

$ErrorActionPreference = 'Stop'
$executablePath = (Resolve-Path -LiteralPath $Executable).Path
if (-not (Test-Path -LiteralPath $executablePath -PathType Leaf)) {
    throw "Candidate executable not found: $Executable"
}
$processName = [IO.Path]::GetFileNameWithoutExtension($executablePath)
$existing = @(Get-Process -Name $processName -ErrorAction SilentlyContinue)
if ($existing.Count -gt 0) {
    $existingIds = @($existing | ForEach-Object { $_.Id }) -join ', '
    throw "Close other instances of $processName (pids $existingIds) before running the IPC smoke harness."
}
if ([string]::IsNullOrWhiteSpace($OutputDirectory)) {
    $OutputDirectory = Join-Path ([IO.Path]::GetTempPath()) ('commandeer-ipc-smoke-run-' + [guid]::NewGuid().ToString('N'))
}
New-Item -ItemType Directory -Path $OutputDirectory -Force | Out-Null
$outputPath = (Resolve-Path -LiteralPath $OutputDirectory).Path
$reportPath = Join-Path $outputPath 'ipc-smoke-report.json'

$runToken = [guid]::NewGuid().ToString('N').Substring(0, 8)
$profileRoot = Join-Path $outputPath ('profile-' + [guid]::NewGuid().ToString('N'))
$documentsDirectory = Join-Path (Join-Path $profileRoot 'home') 'Documents'
New-Item -ItemType Directory -Path $documentsDirectory -Force | Out-Null
$syntheticLabel = 'synthetic-ipc-' + $runToken + '.txt'
[IO.File]::WriteAllText(
    (Join-Path $documentsDirectory $syntheticLabel),
    "Synthetic fixture data for IPC smoke harness.`n",
    (New-Object Text.UTF8Encoding $false)
)

Add-Type -AssemblyName System.Windows.Forms, System.Drawing, UIAutomationClient, UIAutomationTypes
if (-not ('IpcSmokeNative' -as [type])) {
    Add-Type -TypeDefinition @'
using System;
using System.Collections.Generic;
using System.Runtime.InteropServices;
using System.Text;

public static class IpcSmokeNative {
    [StructLayout(LayoutKind.Sequential)]
    public struct Point { public int X, Y; }

    private delegate bool EnumWindowsProc(IntPtr window, IntPtr parameter);

    [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
    [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr window, out uint process);
    [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr window);
    [DllImport("user32.dll")] private static extern bool EnumWindows(EnumWindowsProc callback, IntPtr parameter);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] private static extern int GetClassName(IntPtr window, StringBuilder buffer, int capacity);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] private static extern int GetWindowText(IntPtr window, StringBuilder buffer, int capacity);
    [DllImport("user32.dll")] public static extern IntPtr WindowFromPoint(Point point);
    [DllImport("user32.dll")] public static extern bool GetCursorPos(out Point point);
    [DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
    [DllImport("user32.dll")] public static extern void mouse_event(uint flags, uint x, uint y, uint data, IntPtr extra);

    public static uint Owner(IntPtr window) {
        uint process;
        GetWindowThreadProcessId(window, out process);
        return process;
    }

    public static uint ForegroundProcessId() {
        return Owner(GetForegroundWindow());
    }

    public static bool ForegroundOwnedBy(uint processId) {
        return Owner(GetForegroundWindow()) == processId;
    }

    public static IntPtr[] VisibleWindows(uint processId) {
        List<IntPtr> found = new List<IntPtr>();
        EnumWindows(delegate(IntPtr window, IntPtr parameter) {
            if (Owner(window) == processId && IsWindowVisible(window)) {
                found.Add(window);
            }
            return true;
        }, IntPtr.Zero);
        return found.ToArray();
    }

    public static string DescribeWindows(uint processId) {
        List<string> rows = new List<string>();
        EnumWindows(delegate(IntPtr window, IntPtr parameter) {
            if (Owner(window) == processId) {
                StringBuilder className = new StringBuilder(256);
                GetClassName(window, className, className.Capacity);
                StringBuilder title = new StringBuilder(256);
                GetWindowText(window, title, title.Capacity);
                rows.Add(
                    "hwnd=0x" + window.ToInt64().ToString("X") +
                    " visible=" + (IsWindowVisible(window) ? "true" : "false") +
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
}
'@
}

$report = [ordered]@{
    Harness = 'native/bench/windows-ipc-smoke.ps1'
    ReportKind = 'synthetic-single-instance-ipc-routing'
    SyntheticOnly = $true
    Executable = $executablePath
    ProcessName = $processName
    ProcessId = $null
    OutputDirectory = $outputPath
    ProfileFixtureRoot = $profileRoot
    SyntheticFixtureFiles = @($syntheticLabel)
    AutoHideDisabledForHarness = $true
    EnterSent = $false
    ClipboardUsed = $false
    ShellProtocolUsed = $false
    RegistryMutated = $false
    RealProfileAccessedInAssertions = $false
    LeafExecutionRequested = $false
    StartedAt = (Get-Date).ToString('o')
    SecondaryProcesses = @()
    Scenarios = @()
    Teardown = $null
    Error = $null
}

$results = New-Object System.Collections.Generic.List[object]
$secondaryProcesses = New-Object System.Collections.Generic.List[object]
$activeScenario = $null
$failure = $null
$primary = $null
$primaryPid = $null
$fixture = $null
$oldCursor = New-Object IpcSmokeNative+Point
$cursorCaptured = $false
$paletteWindow = [IntPtr]::Zero

function Round-Ms($Value) {
    if ($null -eq $Value) { return $null }
    return [Math]::Round([double]$Value, 3)
}

function Wait-FixtureForeground([int]$TimeoutMs) {
    $timer = [Diagnostics.Stopwatch]::StartNew()
    do {
        if ([IpcSmokeNative]::Owner([IpcSmokeNative]::GetForegroundWindow()) -eq [uint32]$PID) { return $true }
        [Windows.Forms.Application]::DoEvents()
        [Threading.Thread]::Yield() | Out-Null
    } while ($timer.ElapsedMilliseconds -lt $TimeoutMs)
    return $false
}

function Ensure-FixtureForeground {
    if ([IpcSmokeNative]::Owner([IpcSmokeNative]::GetForegroundWindow()) -eq [uint32]$PID) { return }
    $fixture.Activate()
    [Windows.Forms.Application]::DoEvents()
    if ([IpcSmokeNative]::Owner([IpcSmokeNative]::GetForegroundWindow()) -ne [uint32]$PID) {
        $point = New-Object IpcSmokeNative+Point
        $point.X = $fixture.Left + [int]($fixture.Width / 2)
        $point.Y = $fixture.Top + [int]($fixture.Height / 2)
        if ([IpcSmokeNative]::Owner([IpcSmokeNative]::WindowFromPoint($point)) -eq [uint32]$PID) {
            [void][IpcSmokeNative]::SetCursorPos($point.X, $point.Y)
            [IpcSmokeNative]::Click()
            [Windows.Forms.Application]::DoEvents()
        }
    }
    if (-not (Wait-FixtureForeground 2000)) {
        throw 'The synthetic foreground fixture could not take foreground.'
    }
}

function New-CandidateStartInfo([string[]]$Arguments) {
    $info = New-Object Diagnostics.ProcessStartInfo
    $info.FileName = $executablePath
    $info.WorkingDirectory = $outputPath
    $info.UseShellExecute = $false
    $info.CreateNoWindow = $true
    $info.EnvironmentVariables['COMMANDEER_PROFILE_ROOT'] = $profileRoot
    $info.EnvironmentVariables['COMMANDEER_NO_AUTOHIDE'] = '1'
    if ($null -ne $Arguments -and $Arguments.Count -gt 0) {
        $parts = New-Object System.Collections.Generic.List[string]
        foreach ($argument in $Arguments) {
            if ($argument -match '[\s"]') {
                $escaped = $argument -replace '"', '\"'
                $parts.Add('"' + $escaped + '"')
            } else {
                $parts.Add($argument)
            }
        }
        $info.Arguments = ($parts.ToArray() -join ' ')
    }
    return $info
}

function Invoke-Secondary([string]$Label, [string[]]$Arguments) {
    $timer = [Diagnostics.Stopwatch]::StartNew()
    $secondary = [Diagnostics.Process]::Start((New-CandidateStartInfo -Arguments $Arguments))
    $secondaryPid = $secondary.Id
    if ($secondaryPid -eq $primaryPid) {
        $secondary.Dispose()
        throw "Secondary launch '$Label' unexpectedly reported the primary pid $primaryPid."
    }
    try {
        $exited = $secondary.WaitForExit($ExitTimeoutMs)
        if (-not $exited) {
            try { $secondary.Kill() } catch {}
            try { [void]$secondary.WaitForExit(3000) } catch {}
        }
        $elapsedMs = $timer.Elapsed.TotalMilliseconds
        $exitCode = if ($exited) { $secondary.ExitCode } else { $null }
    } finally {
        try { $secondary.Dispose() } catch {}
    }
    $residual = Get-Process -Id $secondaryPid -ErrorAction SilentlyContinue
    $record = [ordered]@{
        Label = $Label
        Arguments = @($Arguments)
        ProcessId = $secondaryPid
        ExitObserved = $exited
        ExitCode = $exitCode
        ExitMs = Round-Ms $elapsedMs
        ProcessGone = ($null -eq $residual)
    }
    $secondaryProcesses.Add([pscustomobject]$record)
    if (-not $exited) {
        throw "Secondary launch '$Label' (pid $secondaryPid) did not exit within $ExitTimeoutMs ms."
    }
    if ($exitCode -ne 0) {
        throw "Secondary launch '$Label' exited with code $exitCode (expected 0)."
    }
    if ($null -ne $residual) {
        throw "Secondary launch '$Label' process $secondaryPid is still present after exit."
    }
    return [pscustomobject]$record
}

function Assert-PrimaryAliveAndOnly([string]$Context) {
    if ($null -eq $primary) { throw 'Primary process was not started.' }
    if ($primary.HasExited) {
        throw "Primary process $primaryPid exited during $Context with code $($primary.ExitCode)."
    }
    $timer = [Diagnostics.Stopwatch]::StartNew()
    $ids = @()
    do {
        $candidateProcesses = @(Get-Process -Name $processName -ErrorAction SilentlyContinue)
        $ids = @($candidateProcesses | ForEach-Object { $_.Id })
        if ($candidateProcesses.Count -eq 1 -and $ids[0] -eq $primaryPid) { return $true }
        Start-Sleep -Milliseconds 25
    } while ($timer.ElapsedMilliseconds -lt 1000)
    throw "Expected only primary pid $primaryPid for '$processName' during $Context; observed pids [$($ids -join ', ')]."
}

function Wait-PaletteVisible([int]$TimeoutMs) {
    $timer = [Diagnostics.Stopwatch]::StartNew()
    do {
        if ($null -ne $primary -and $primary.HasExited) {
            throw "Primary process exited with code $($primary.ExitCode) while waiting for the palette."
        }
        if ([IpcSmokeNative]::ForegroundOwnedBy([uint32]$primaryPid)) {
            $foreground = [IpcSmokeNative]::GetForegroundWindow()
            if ([IpcSmokeNative]::IsWindowVisible($foreground)) {
                return [pscustomobject]@{
                    Handle = $foreground
                    ElapsedMs = $timer.Elapsed.TotalMilliseconds
                }
            }
        }
        Start-Sleep -Milliseconds 15
    } while ($timer.ElapsedMilliseconds -lt $TimeoutMs)
    return [pscustomobject]@{ Handle = [IntPtr]::Zero; ElapsedMs = $null }
}

function Wait-PaletteHidden([IntPtr]$Window, [int]$TimeoutMs) {
    $timer = [Diagnostics.Stopwatch]::StartNew()
    do {
        if ($null -ne $primary -and $primary.HasExited) {
            throw "Primary process exited with code $($primary.ExitCode) while waiting for the palette to hide."
        }
        if (
            -not [IpcSmokeNative]::IsWindowVisible($Window) -and
            [IpcSmokeNative]::VisibleWindows([uint32]$primaryPid).Length -eq 0
        ) {
            return $timer.Elapsed.TotalMilliseconds
        }
        Start-Sleep -Milliseconds 15
    } while ($timer.ElapsedMilliseconds -lt $TimeoutMs)
    return $null
}

function Read-AccessibleSnapshot([IntPtr]$Window) {
    $snapshot = [pscustomobject]@{
        Available = $false
        RootName = $null
        Names = @()
        Texts = @()
        ListItems = @()
        EditValues = @()
    }
    try {
        $root = [Windows.Automation.AutomationElement]::FromHandle($Window)
        if ($null -eq $root) { return $snapshot }
        $snapshot.Available = $true
        try {
            $snapshot.RootName = [string]$root.Current.Name
        } catch [Windows.Automation.ElementNotAvailableException] {
        } catch [System.Runtime.InteropServices.COMException] {
        }

        $elements = $root.FindAll(
            [Windows.Automation.TreeScope]::Descendants,
            [Windows.Automation.Condition]::TrueCondition
        )
        $names = New-Object System.Collections.Generic.List[string]
        $texts = New-Object System.Collections.Generic.List[string]
        $items = New-Object System.Collections.Generic.List[string]
        $edits = New-Object System.Collections.Generic.List[string]
        foreach ($element in $elements) {
            try {
                $name = [string]$element.Current.Name
                $typeName = ''
                try {
                    $typeName = [string]$element.Current.ControlType.ProgrammaticName
                } catch [Windows.Automation.ElementNotAvailableException] {
                } catch [System.Runtime.InteropServices.COMException] {
                }
                if (-not [string]::IsNullOrEmpty($name) -and -not $names.Contains($name)) {
                    $names.Add($name)
                }
                if ($typeName -eq 'ControlType.Text') {
                    if (-not [string]::IsNullOrEmpty($name) -and -not $texts.Contains($name)) {
                        $texts.Add($name)
                    }
                } elseif ($typeName -eq 'ControlType.ListItem') {
                    if (-not [string]::IsNullOrEmpty($name) -and -not $items.Contains($name)) {
                        $items.Add($name)
                    }
                } elseif ($typeName -eq 'ControlType.Edit') {
                    $valuePattern = $null
                    if ($element.TryGetCurrentPattern(
                        [Windows.Automation.ValuePattern]::Pattern,
                        [ref]$valuePattern
                    )) {
                        $value = [string]$valuePattern.Current.Value
                        if (-not $edits.Contains($value)) { $edits.Add($value) }
                    }
                }
            } catch [Windows.Automation.ElementNotAvailableException] {
            } catch [System.Runtime.InteropServices.COMException] {
            }
        }
        $snapshot.Names = $names.ToArray()
        $snapshot.Texts = $texts.ToArray()
        $snapshot.ListItems = $items.ToArray()
        $snapshot.EditValues = $edits.ToArray()
    } catch [Windows.Automation.ElementNotAvailableException] {
        return $snapshot
    } catch [System.Runtime.InteropServices.COMException] {
        return $snapshot
    } catch {
        $snapshot.Available = $false
        return $snapshot
    }
    return $snapshot
}

function Format-SnapshotSummary($Snapshot) {
    if ($null -eq $Snapshot) { return '<none>' }
    if (-not $Snapshot.Available) { return '<unavailable>' }
    $names = @($Snapshot.Names)
    if ($names.Count -gt 30) {
        $nameSummary = (@($names | Select-Object -First 30) -join ' | ') + ' | ...'
    } else {
        $nameSummary = $names -join ' | '
    }
    $editSummary = @($Snapshot.EditValues) -join ' | '
    return "root='$($Snapshot.RootName)'; names=[$nameSummary]; edits=[$editSummary]"
}

function Wait-Accessible([IntPtr]$Window, [string]$Expectation, [int]$TimeoutMs) {
    $timer = [Diagnostics.Stopwatch]::StartNew()
    $last = $null
    do {
        if ($null -ne $primary -and $primary.HasExited) {
            throw "Primary process exited with code $($primary.ExitCode) while waiting for accessible $Expectation."
        }
        $last = Read-AccessibleSnapshot $Window
        if ($last.Available) {
            $names = @($last.Names)
            $satisfied = $false
            if ($Expectation -eq 'mixer') {
                $hasTitle = ($names -ccontains 'Volume Mixer') -or ($last.RootName -ceq 'Volume Mixer')
                $hasFooter = @($names | Where-Object {
                    $_ -match 'Adjust.*Enter Mute.*Esc Back'
                }).Count -gt 0
                $paletteEditAbsent = @($last.EditValues).Count -eq 0
                $satisfied = $hasTitle -and ($hasFooter -or $paletteEditAbsent)
            } elseif ($Expectation -eq 'unavailable') {
                $satisfied = (
                    $names -ccontains 'This command is unavailable in the native palette'
                ) -or (
                    $last.RootName -ceq 'This command is unavailable in the native palette'
                )
            }
            if ($satisfied) {
                return [pscustomobject]@{
                    Success = $true
                    ElapsedMs = $timer.Elapsed.TotalMilliseconds
                    Snapshot = $last
                    Failure = $null
                }
            }
        }
        Start-Sleep -Milliseconds 25
    } while ($timer.ElapsedMilliseconds -lt $TimeoutMs)
    return [pscustomobject]@{
        Success = $false
        ElapsedMs = $null
        Snapshot = $last
        Failure = "Expected accessible $Expectation within $TimeoutMs ms. Observed $(Format-SnapshotSummary $last)."
    }
}

try {
    if (-not [IpcSmokeNative]::GetCursorPos([ref]$oldCursor)) {
        throw 'Could not read the current cursor position.'
    }
    $cursorCaptured = $true

    $fixture = New-Object Windows.Forms.Form
    $fixture.Text = 'Commandeer IPC smoke fixture'
    $fixture.FormBorderStyle = [Windows.Forms.FormBorderStyle]::FixedSingle
    $fixture.StartPosition = [Windows.Forms.FormStartPosition]::Manual
    $fixture.TopMost = $true
    $fixture.ShowInTaskbar = $false
    $fixture.Width = 320
    $fixture.Height = 160
    $cursorPoint = New-Object Drawing.Point -ArgumentList $oldCursor.X, $oldCursor.Y
    $screen = [Windows.Forms.Screen]::FromPoint($cursorPoint)
    $fixture.Location = New-Object Drawing.Point -ArgumentList ($screen.WorkingArea.Left + 24), ($screen.WorkingArea.Top + 24)
    $fixture.BackColor = [Drawing.Color]::FromArgb(46, 52, 68)
    $fixture.Show()
    $fixture.Activate()
    [Windows.Forms.Application]::DoEvents()
    Ensure-FixtureForeground
    $fixture.TopMost = $false
    [Windows.Forms.Application]::DoEvents()
    Ensure-FixtureForeground

    $primary = [Diagnostics.Process]::Start((New-CandidateStartInfo -Arguments @()))
    $primaryPid = $primary.Id
    $report.ProcessId = $primaryPid

    # Scenario 1: a normal first launch remains resident and hidden.
    $activeScenario = [ordered]@{
        Scenario = 'first-launch-resident-hidden'
        EnterSent = $false
        ClipboardUsed = $false
        LeafExecutionRequested = $false
    }
    $startupTimer = [Diagnostics.Stopwatch]::StartNew()
    $sawVisibleDuringStartup = $false
    $firstVisibleAtMs = $null
    do {
        if ($primary.HasExited) {
            throw "Primary exited during hidden startup with code $($primary.ExitCode)."
        }
        $visibleDuringStartup = [IpcSmokeNative]::VisibleWindows([uint32]$primaryPid)
        if ($visibleDuringStartup.Length -gt 0) {
            $sawVisibleDuringStartup = $true
            if ($null -eq $firstVisibleAtMs) {
                $firstVisibleAtMs = $startupTimer.Elapsed.TotalMilliseconds
            }
        }
        if ($startupTimer.ElapsedMilliseconds -lt $StartupDelayMs) {
            Start-Sleep -Milliseconds 20
        }
    } while ($startupTimer.ElapsedMilliseconds -lt $StartupDelayMs)
    if ($sawVisibleDuringStartup) {
        throw "Primary showed a visible window during hidden startup at $(Round-Ms $firstVisibleAtMs) ms."
    }
    Assert-PrimaryAliveAndOnly 'hidden startup' | Out-Null
    if ([IpcSmokeNative]::ForegroundOwnedBy([uint32]$primaryPid)) {
        throw 'Primary owned the foreground during hidden startup.'
    }
    $activeScenario.StartupDelayMs = $StartupDelayMs
    $activeScenario.ProcessAlive = (-not $primary.HasExited)
    $activeScenario.VisibleWindowObservedDuringStartup = $sawVisibleDuringStartup
    $activeScenario.VisibleWindowCount = [IpcSmokeNative]::VisibleWindows([uint32]$primaryPid).Length
    $activeScenario.OwnsForeground = $false
    $activeScenario.Passed = $true
    $results.Add([pscustomobject]$activeScenario)
    $activeScenario = $null

    # Scenario 2: a normal second launch forwards TogglePalette and opens it.
    $activeScenario = [ordered]@{
        Scenario = 'normal-second-launch-toggles-open'
        Arguments = @()
        EnterSent = $false
        ClipboardUsed = $false
        LeafExecutionRequested = $false
    }
    Ensure-FixtureForeground
    $secondOpen = Invoke-Secondary 'normal-toggle-open' @()
    $visibleResult = Wait-PaletteVisible $OpenTimeoutMs
    if ($visibleResult.Handle -eq [IntPtr]::Zero) {
        throw "The palette did not become visible after a normal second launch within $OpenTimeoutMs ms. Windows: $([IpcSmokeNative]::DescribeWindows([uint32]$primaryPid))"
    }
    Assert-PrimaryAliveAndOnly 'normal toggle open' | Out-Null
    $paletteWindow = $visibleResult.Handle
    $report.PaletteWindowHandle = [int64]$paletteWindow
    $paletteOwner = [IpcSmokeNative]::Owner($paletteWindow)
    if ($paletteOwner -ne [uint32]$primaryPid) {
        throw "The visible palette window owner pid $paletteOwner does not match the original primary pid $primaryPid."
    }
    $activeScenario.SecondaryProcessId = $secondOpen.ProcessId
    $activeScenario.SecondaryExitCode = $secondOpen.ExitCode
    $activeScenario.PrimaryProcessId = $primaryPid
    $activeScenario.PaletteOwnerProcessId = $paletteOwner
    $activeScenario.SamePrimaryProcessId = $true
    $activeScenario.PrimaryProcessAlive = (-not $primary.HasExited)
    $activeScenario.PaletteVisible = $true
    $activeScenario.PaletteWindowHandle = [int64]$paletteWindow
    $activeScenario.PaletteForeground = [IpcSmokeNative]::ForegroundOwnedBy([uint32]$primaryPid)
    $activeScenario.OpenMs = Round-Ms $visibleResult.ElapsedMs
    $activeScenario.Passed = $true
    $results.Add([pscustomobject]$activeScenario)
    $activeScenario = $null

    # Scenario 3: commandeer://open leaves the visible palette visible.
    $activeScenario = [ordered]@{
        Scenario = 'open-uri-leaves-palette-visible'
        Arguments = @('commandeer://open')
        EnterSent = $false
        ClipboardUsed = $false
        LeafExecutionRequested = $false
    }
    $openUriSecondary = Invoke-Secondary 'open-uri' @('commandeer://open')
    Start-Sleep -Milliseconds 250
    Assert-PrimaryAliveAndOnly 'open URI' | Out-Null
    if (-not [IpcSmokeNative]::IsWindowVisible($paletteWindow)) {
        throw 'The palette became hidden after commandeer://open.'
    }
    if (-not [IpcSmokeNative]::ForegroundOwnedBy([uint32]$primaryPid)) {
        throw "The palette lost foreground after commandeer://open (foreground pid $([IpcSmokeNative]::ForegroundProcessId()), expected $primaryPid)."
    }
    $activeScenario.SecondaryProcessId = $openUriSecondary.ProcessId
    $activeScenario.SecondaryExitCode = $openUriSecondary.ExitCode
    $activeScenario.PrimaryProcessId = $primaryPid
    $activeScenario.SamePrimaryProcessId = $true
    $activeScenario.PrimaryProcessAlive = (-not $primary.HasExited)
    $activeScenario.PaletteVisible = $true
    $activeScenario.PaletteForeground = $true
    $activeScenario.SamePaletteWindow = ([IpcSmokeNative]::GetForegroundWindow() -eq $paletteWindow)
    $activeScenario.Passed = $true
    $results.Add([pscustomobject]$activeScenario)
    $activeScenario = $null

    # Scenario 4: an unknown synthetic command ID navigates without leaf execution.
    $unknownId = 'synthetic:unavailable-' + $runToken
    $unknownUri = 'commandeer://command/synthetic%3Aunavailable-' + $runToken
    $activeScenario = [ordered]@{
        Scenario = 'unknown-synthetic-command-uri-no-leaf-execution'
        Arguments = @($unknownUri)
        SyntheticCommandId = $unknownId
        EnterSent = $false
        ClipboardUsed = $false
        LeafExecutionRequested = $false
    }
    $unknownSecondary = Invoke-Secondary 'unknown-navigation-uri' @($unknownUri)
    $unknownObserved = Wait-Accessible $paletteWindow 'unavailable' $AccessibleTimeoutMs
    if (-not $unknownObserved.Success) { throw $unknownObserved.Failure }
    Assert-PrimaryAliveAndOnly 'unknown navigation URI' | Out-Null
    if (-not [IpcSmokeNative]::IsWindowVisible($paletteWindow)) {
        throw 'The palette became hidden after an unknown navigation URI.'
    }
    $activeScenario.SecondaryProcessId = $unknownSecondary.ProcessId
    $activeScenario.SecondaryExitCode = $unknownSecondary.ExitCode
    $activeScenario.PrimaryProcessId = $primaryPid
    $activeScenario.SamePrimaryProcessId = $true
    $activeScenario.PrimaryProcessAlive = (-not $primary.HasExited)
    $activeScenario.PaletteVisible = $true
    $activeScenario.AvailableErrorObserved = $true
    $activeScenario.ErrorMessage = 'This command is unavailable in the native palette'
    $activeScenario.AccessibleElapsedMs = Round-Ms $unknownObserved.ElapsedMs
    $activeScenario.Passed = $true
    $results.Add([pscustomobject]$activeScenario)
    $activeScenario = $null

    # Scenario 5: a normal second launch hides the visible palette.
    $activeScenario = [ordered]@{
        Scenario = 'normal-second-launch-hides-palette'
        Arguments = @()
        EnterSent = $false
        ClipboardUsed = $false
        LeafExecutionRequested = $false
    }
    $secondHide = Invoke-Secondary 'normal-toggle-hide' @()
    $hiddenMs = Wait-PaletteHidden $paletteWindow $HideTimeoutMs
    if ($null -eq $hiddenMs) {
        throw "The palette did not hide after a normal second launch within $HideTimeoutMs ms. Windows: $([IpcSmokeNative]::DescribeWindows([uint32]$primaryPid))"
    }
    Assert-PrimaryAliveAndOnly 'normal toggle hide' | Out-Null
    $activeScenario.SecondaryProcessId = $secondHide.ProcessId
    $activeScenario.SecondaryExitCode = $secondHide.ExitCode
    $activeScenario.PrimaryProcessId = $primaryPid
    $activeScenario.SamePrimaryProcessId = $true
    $activeScenario.PrimaryProcessAlive = (-not $primary.HasExited)
    $activeScenario.PaletteHidden = $true
    $activeScenario.HiddenMs = Round-Ms $hiddenMs
    $activeScenario.VisibleWindowCount = [IpcSmokeNative]::VisibleWindows([uint32]$primaryPid).Length
    $activeScenario.Passed = $true
    $results.Add([pscustomobject]$activeScenario)
    $activeScenario = $null

    # Scenario 6: the supported non-app volume:mixer URI opens from hidden and navigates.
    $activeScenario = [ordered]@{
        Scenario = 'mixer-navigation-uri-opens-from-hidden-and-navigates'
        Arguments = @('commandeer://command/volume%3Amixer')
        SyntheticCommandId = 'volume:mixer'
        BuiltInSyntheticRecord = $true
        EnterSent = $false
        ClipboardUsed = $false
        LeafExecutionRequested = $false
    }
    Ensure-FixtureForeground
    if ([IpcSmokeNative]::VisibleWindows([uint32]$primaryPid).Length -ne 0) {
        throw 'The palette was not hidden before the mixer navigation URI launch.'
    }
    $previousPaletteWindow = $paletteWindow
    $mixerSecondary = Invoke-Secondary 'mixer-navigation-uri' @('commandeer://command/volume%3Amixer')
    $mixerVisibleResult = Wait-PaletteVisible $OpenTimeoutMs
    if ($mixerVisibleResult.Handle -eq [IntPtr]::Zero) {
        throw "The palette did not become visible for the mixer navigation URI within $OpenTimeoutMs ms. Windows: $([IpcSmokeNative]::DescribeWindows([uint32]$primaryPid))"
    }
    $mixerWindow = $mixerVisibleResult.Handle
    $mixerOwner = [IpcSmokeNative]::Owner($mixerWindow)
    if ($mixerOwner -ne [uint32]$primaryPid) {
        throw "The mixer palette window owner pid $mixerOwner does not match the original primary pid $primaryPid."
    }
    $mixerObserved = Wait-Accessible $mixerWindow 'mixer' $AccessibleTimeoutMs
    if (-not $mixerObserved.Success) { throw $mixerObserved.Failure }
    Assert-PrimaryAliveAndOnly 'mixer navigation URI' | Out-Null
    $samePaletteWindow = ($mixerWindow -eq $previousPaletteWindow)
    $paletteWindow = $mixerWindow
    $report.PaletteWindowHandle = [int64]$paletteWindow
    $activeScenario.SecondaryProcessId = $mixerSecondary.ProcessId
    $activeScenario.SecondaryExitCode = $mixerSecondary.ExitCode
    $activeScenario.PrimaryProcessId = $primaryPid
    $activeScenario.PaletteOwnerProcessId = $mixerOwner
    $activeScenario.SamePrimaryProcessId = $true
    $activeScenario.PrimaryProcessAlive = (-not $primary.HasExited)
    $activeScenario.PaletteVisible = $true
    $activeScenario.PaletteForeground = [IpcSmokeNative]::ForegroundOwnedBy([uint32]$primaryPid)
    $activeScenario.SamePaletteWindowHandle = $samePaletteWindow
    $activeScenario.PaletteWindowHandle = [int64]$mixerWindow
    $mixerNames = @($mixerObserved.Snapshot.Names)
    $activeScenario.MixerAccessibleTitleObserved = (
        ($mixerNames -ccontains 'Volume Mixer') -or
        ($mixerObserved.Snapshot.RootName -ceq 'Volume Mixer')
    )
    $activeScenario.MixerFooterObserved = @($mixerNames | Where-Object {
        $_ -match 'Adjust.*Enter Mute.*Esc Back'
    }).Count -gt 0
    $activeScenario.MixerPaletteEditAbsent = @($mixerObserved.Snapshot.EditValues).Count -eq 0
    $activeScenario.OpenMs = Round-Ms $mixerVisibleResult.ElapsedMs
    $activeScenario.NavigationObservedMs = Round-Ms $mixerObserved.ElapsedMs
    $activeScenario.Passed = $true
    $results.Add([pscustomobject]$activeScenario)
    $activeScenario = $null

    # Scenario 7: a normal second launch still hides the palette from the mixer page.
    $activeScenario = [ordered]@{
        Scenario = 'normal-second-launch-hides-palette-after-mixer'
        Arguments = @()
        EnterSent = $false
        ClipboardUsed = $false
        LeafExecutionRequested = $false
    }
    $secondHideAfterMixer = Invoke-Secondary 'normal-toggle-hide-after-mixer' @()
    $hiddenAfterMixerMs = Wait-PaletteHidden $paletteWindow $HideTimeoutMs
    if ($null -eq $hiddenAfterMixerMs) {
        throw "The palette did not hide from the mixer page after a normal second launch within $HideTimeoutMs ms. Windows: $([IpcSmokeNative]::DescribeWindows([uint32]$primaryPid))"
    }
    Assert-PrimaryAliveAndOnly 'normal toggle hide after mixer' | Out-Null
    $activeScenario.SecondaryProcessId = $secondHideAfterMixer.ProcessId
    $activeScenario.SecondaryExitCode = $secondHideAfterMixer.ExitCode
    $activeScenario.PrimaryProcessId = $primaryPid
    $activeScenario.SamePrimaryProcessId = $true
    $activeScenario.PrimaryProcessAlive = (-not $primary.HasExited)
    $activeScenario.PaletteHidden = $true
    $activeScenario.HiddenMs = Round-Ms $hiddenAfterMixerMs
    $activeScenario.VisibleWindowCount = [IpcSmokeNative]::VisibleWindows([uint32]$primaryPid).Length
    $activeScenario.Passed = $true
    $results.Add([pscustomobject]$activeScenario)
    $activeScenario = $null
} catch {
    if ($null -ne $activeScenario) {
        $activeScenario.Passed = $false
        $activeScenario.Error = $_.Exception.Message
        $results.Add([pscustomobject]$activeScenario)
        $activeScenario = $null
    }
    $failure = $_.Exception.Message
} finally {
    $teardown = [ordered]@{
        PrimaryProcessId = $primaryPid
        PrimaryKillIssued = $false
        PrimaryExited = $false
        ResidualPrimaryProcess = $false
        FixtureDisposed = $false
        CursorRestored = $false
        Error = $null
    }
    if ($null -ne $primary) {
        try {
            if (-not $primary.HasExited) {
                $primary.Kill()
                $teardown.PrimaryKillIssued = $true
            }
            $exitedAfterKill = $primary.WaitForExit(5000)
            if (-not $exitedAfterKill -and -not $primary.HasExited) {
                $teardown.Error = 'Primary process did not exit within 5000 ms after kill.'
            }
            if ($primary.HasExited) {
                $teardown.PrimaryExited = $true
            }
        } catch {
            $teardown.Error = $_.Exception.Message
        }
        try {
            $residualPrimary = Get-Process -Id $primaryPid -ErrorAction SilentlyContinue
            $teardown.ResidualPrimaryProcess = ($null -ne $residualPrimary)
        } catch {
            if ($null -eq $teardown.Error) { $teardown.Error = $_.Exception.Message }
        }
        try { $primary.Dispose() } catch {}
    }
    if ($null -ne $fixture) {
        try {
            $fixture.Close()
            $fixture.Dispose()
            $teardown.FixtureDisposed = $true
        } catch {
            if ($null -eq $teardown.Error) { $teardown.Error = $_.Exception.Message }
        }
    }
    if ($cursorCaptured) {
        try {
            [void][IpcSmokeNative]::SetCursorPos($oldCursor.X, $oldCursor.Y)
            $teardown.CursorRestored = $true
        } catch {
            if ($null -eq $teardown.Error) { $teardown.Error = $_.Exception.Message }
        }
    }
    $report.Teardown = $teardown
    $teardownFailed = $teardown.ResidualPrimaryProcess -or ($null -ne $teardown.Error) -or (-not $teardown.PrimaryExited)
    if ($teardownFailed) {
        $teardownMessage = "Teardown failed: primaryExited=$($teardown.PrimaryExited); residualPrimary=$($teardown.ResidualPrimaryProcess); error='$($teardown.Error)'."
        if ($null -eq $failure) {
            $failure = $teardownMessage
        } else {
            $failure = "$failure | $teardownMessage"
        }
    }
}

$report.SecondaryProcesses = $secondaryProcesses.ToArray()
$report.Scenarios = $results.ToArray()
$report.Error = $failure
$report.FinishedAt = (Get-Date).ToString('o')
$json = $report | ConvertTo-Json -Depth 10
[IO.File]::WriteAllText($reportPath, $json, (New-Object Text.UTF8Encoding $false))

Write-Output "Report: $reportPath"
Write-Output "Profile fixture root: $profileRoot"
$results | ForEach-Object { Write-Output $_ }
if ($null -ne $failure) { throw $failure }
