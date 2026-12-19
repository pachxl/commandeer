param(
    [Parameter(Mandatory)][string]$Executable,
    [string]$OutputDirectory,
    [ValidateRange(0, 60000)][int]$StartupDelayMs = 4000,
    [ValidateRange(100, 60000)][int]$QueryTimeoutMs = 6000,
    [ValidateRange(100, 30000)][int]$OpenTimeoutMs = 3000,
    [ValidateRange(100, 30000)][int]$HideTimeoutMs = 3000,
    [ValidateRange(0, 1000)][int]$QueryChangeDelayMs = 0
)

# Synthetic Windows GPUI query-mode harness.
# Uses an isolated profile fixture, physical Ctrl+Space, Win32 Unicode SendInput,
# and UIA-observed synthetic rows/previews. It never sends Enter, never touches
# the clipboard, never launches a file, and never asserts on real profile data.

$ErrorActionPreference = 'Stop'
$executablePath = (Resolve-Path -LiteralPath $Executable).Path
if (-not (Test-Path -LiteralPath $executablePath -PathType Leaf)) {
    throw "Candidate executable not found: $Executable"
}
if (Get-Process -Name ([IO.Path]::GetFileNameWithoutExtension($executablePath)) -ErrorAction SilentlyContinue) {
    throw 'Close other instances of the candidate executable before running the query-modes harness.'
}
if ([string]::IsNullOrWhiteSpace($OutputDirectory)) {
    $OutputDirectory = Join-Path ([IO.Path]::GetTempPath()) ('commandeer-query-modes-run-' + [guid]::NewGuid().ToString('N'))
}
New-Item -ItemType Directory -Path $OutputDirectory -Force | Out-Null
$outputPath = (Resolve-Path -LiteralPath $OutputDirectory).Path
$reportPath = Join-Path $outputPath 'query-modes-report.json'

$runToken = [guid]::NewGuid().ToString('N').Substring(0, 8)
$firstToken = 'zephyr' + $runToken
$secondToken = 'quasar' + $runToken
$firstLabel = 'synthetic-' + $firstToken + '.txt'
$secondLabel = 'synthetic-' + $secondToken + '.txt'
$profileRoot = Join-Path $outputPath ('profile-' + [guid]::NewGuid().ToString('N'))
$documentsDirectory = Join-Path (Join-Path $profileRoot 'home') 'Documents'
New-Item -ItemType Directory -Path $documentsDirectory -Force | Out-Null
$utf8 = New-Object Text.UTF8Encoding $false
[IO.File]::WriteAllText((Join-Path $documentsDirectory $firstLabel), "Synthetic fixture data for query-modes harness.`n", $utf8)
[IO.File]::WriteAllText((Join-Path $documentsDirectory $secondLabel), "Synthetic fixture data for query-modes harness.`n", $utf8)

Add-Type -AssemblyName System.Windows.Forms, System.Drawing, UIAutomationClient, UIAutomationTypes
if (-not ('QueryModesTrace' -as [type])) {
    Add-Type -TypeDefinition @'
using System;
using System.Collections.Generic;
using System.Runtime.InteropServices;

public static class QueryModesTrace {
    [StructLayout(LayoutKind.Sequential)]
    public struct Point { public int X, Y; }

    [StructLayout(LayoutKind.Sequential)]
    public struct Rect { public int Left, Top, Right, Bottom; }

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

    private const uint INPUT_KEYBOARD = 1;
    private const uint KEYEVENTF_KEYUP = 0x0002;
    private const uint KEYEVENTF_UNICODE = 0x0004;

    [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
    [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr window, out uint process);
    [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr window);
    [DllImport("user32.dll")] public static extern IntPtr WindowFromPoint(Point point);
    [DllImport("user32.dll")] public static extern bool GetCursorPos(out Point point);
    [DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
    [DllImport("user32.dll")] public static extern IntPtr SetThreadDpiAwarenessContext(IntPtr context);
    [DllImport("user32.dll")] public static extern uint GetDpiForWindow(IntPtr window);
    [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr window, out Rect rectangle);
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

    public static void SendKey(ushort vk) {
        List<INPUT> events = new List<INPUT>();
        events.Add(VirtualKey(vk, false));
        events.Add(VirtualKey(vk, true));
        SendAll(events);
    }

    public static void SendCtrlSpace() {
        List<INPUT> events = new List<INPUT>();
        events.Add(VirtualKey(0x11, false));
        events.Add(VirtualKey(0x20, false));
        events.Add(VirtualKey(0x20, true));
        events.Add(VirtualKey(0x11, true));
        SendAll(events);
    }

    public static void SendUnicode(string text) {
        List<INPUT> events = new List<INPUT>();
        for (int i = 0; i < text.Length; i++) {
            events.Add(UnicodeUnit(text[i], false));
            events.Add(UnicodeUnit(text[i], true));
        }
        SendAll(events);
    }

    public static void ReplaceText(string text) {
        List<INPUT> events = new List<INPUT>();
        events.Add(VirtualKey(0x11, false));
        events.Add(VirtualKey(0x41, false));
        events.Add(VirtualKey(0x41, true));
        events.Add(VirtualKey(0x11, true));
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

    public static void Click() {
        mouse_event(2u, 0u, 0u, 0u, IntPtr.Zero);
        mouse_event(4u, 0u, 0u, 0u, IntPtr.Zero);
    }
}
'@
}

$report = [ordered]@{
    Harness = 'native/bench/windows-query-modes.ps1'
    ReportKind = 'synthetic-interactive-query-modes'
    SyntheticOnly = $true
    Executable = $executablePath
    ProcessId = $null
    OutputDirectory = $outputPath
    ProfileFixtureRoot = $profileRoot
    SyntheticFixtureFiles = @($firstLabel, $secondLabel)
    TimingProxy = 'query-dispatch-start-to-first-accessible-correct-row'
    TimingNote = 'File-query proxy timing is dispatch start to the first UIA-observed correct accessible row, not painted-frame presentation evidence. Calc preview is verified through accessible text when exposed, otherwise by palette-frame OCR for content only.'
    PaintedFrameTimingProven = $false
    PaintedFrameCaptured = $false
    FrameCapturePurpose = 'Calc preview content verification fallback only; no frame timing is measured.'
    EnterSent = $false
    ClipboardUsed = $false
    ProcessLaunchesAsserted = $false
    ProfileAccessedInAssertions = $false
    RealDocumentsAccessed = $false
    StartupDelayMs = $StartupDelayMs
    QueryChangeDelayMs = $QueryChangeDelayMs
    StartedAt = (Get-Date).ToString('o')
    Scenarios = @()
    Error = $null
}

$results = New-Object System.Collections.Generic.List[object]
$activeScenario = $null
$failure = $null
$app = $null
$fixture = $null
$editor = $null
$oldDpi = [IntPtr]::Zero
$dpiCaptured = $false
$oldCursor = New-Object QueryModesTrace+Point
$cursorCaptured = $false
$script:ocrInitialized = $false
$script:ocrAwaitMethod = $null
$script:ocrEngine = $null
$script:calcPreviewImagePath = Join-Path $outputPath 'calc-preview.png'
$script:frameCapturedForPreview = $false

function Round-Ms($Value) {
    if ($null -eq $Value) { return $null }
    return [Math]::Round([double]$Value, 3)
}

function Wait-FixtureForeground([int]$TimeoutMs) {
    $timer = [Diagnostics.Stopwatch]::StartNew()
    do {
        $foreground = [QueryModesTrace]::GetForegroundWindow()
        if ([QueryModesTrace]::Owner($foreground) -eq [uint32]$PID) { return $true }
        [Windows.Forms.Application]::DoEvents()
        [Threading.Thread]::Yield() | Out-Null
    } while ($timer.ElapsedMilliseconds -lt $TimeoutMs)
    return $false
}

function Assert-FixtureForeground {
    $foreground = [QueryModesTrace]::GetForegroundWindow()
    $owner = [QueryModesTrace]::Owner($foreground)
    if ($owner -ne [uint32]$PID) {
        throw "Fixture does not own the foreground before input (owner pid $owner, expected $PID)."
    }
    return $foreground
}

function Ensure-FixtureForeground($Form) {
    if ([QueryModesTrace]::Owner([QueryModesTrace]::GetForegroundWindow()) -eq [uint32]$PID) { return }
    $Form.Activate()
    [Windows.Forms.Application]::DoEvents()
    if ([QueryModesTrace]::Owner([QueryModesTrace]::GetForegroundWindow()) -ne [uint32]$PID) {
        $point = New-Object QueryModesTrace+Point
        $point.X = $Form.Left + [int]($Form.Width / 2)
        $point.Y = $Form.Top + [int]($Form.Height / 2)
        if ([QueryModesTrace]::Owner([QueryModesTrace]::WindowFromPoint($point)) -eq [uint32]$PID) {
            [void][QueryModesTrace]::SetCursorPos($point.X, $point.Y)
            [QueryModesTrace]::Click()
            [Windows.Forms.Application]::DoEvents()
        }
    }
    if (-not (Wait-FixtureForeground 2000)) {
        throw 'The fixture could not take foreground.'
    }
    Assert-FixtureForeground | Out-Null
}

function Wait-CandidatePalette([int]$ProcessId, [int]$TimeoutMs) {
    $timer = [Diagnostics.Stopwatch]::StartNew()
    do {
        if ($null -ne $app -and $app.HasExited) { return [IntPtr]::Zero }
        $window = [QueryModesTrace]::GetForegroundWindow()
        if ([QueryModesTrace]::Owner($window) -eq [uint32]$ProcessId -and [QueryModesTrace]::IsWindowVisible($window)) {
            return $window
        }
        [Windows.Forms.Application]::DoEvents()
        [Threading.Thread]::Yield() | Out-Null
    } while ($timer.ElapsedMilliseconds -lt $TimeoutMs)
    return [IntPtr]::Zero
}

function Assert-CandidateForeground([int]$ProcessId, [IntPtr]$PaletteWindow) {
    if ($null -ne $app -and $app.HasExited) {
        throw "Candidate process exited with code $($app.ExitCode)."
    }
    $foreground = [QueryModesTrace]::GetForegroundWindow()
    $owner = [QueryModesTrace]::Owner($foreground)
    if ($owner -ne [uint32]$ProcessId) {
        throw "Candidate does not own the foreground before input (owner pid $owner, expected $ProcessId)."
    }
    if ($foreground -ne $PaletteWindow) {
        throw "Foreground window $foreground is not the palette window $PaletteWindow before input."
    }
    if (-not [QueryModesTrace]::IsWindowVisible($PaletteWindow)) {
        throw "Palette window $PaletteWindow is not visible before input."
    }
    return $foreground
}

function Read-PaletteSnapshot([IntPtr]$Window) {
    $snapshot = [pscustomobject]@{
        Available = $false
        Edits = @()
        Rows = @()
        Texts = @()
    }
    try {
        $root = [Windows.Automation.AutomationElement]::FromHandle($Window)
        if ($null -eq $root) { return $snapshot }
        $snapshot.Available = $true

        $editCondition = New-Object Windows.Automation.PropertyCondition(
            [Windows.Automation.AutomationElement]::ControlTypeProperty,
            [Windows.Automation.ControlType]::Edit
        )
        $editElements = $root.FindAll([Windows.Automation.TreeScope]::Descendants, $editCondition)
        $editValues = New-Object System.Collections.Generic.List[string]
        foreach ($editElement in $editElements) {
            try {
                $valuePattern = $null
                if ($editElement.TryGetCurrentPattern([Windows.Automation.ValuePattern]::Pattern, [ref]$valuePattern)) {
                    $editValues.Add([string]$valuePattern.Current.Value)
                }
            } catch [Windows.Automation.ElementNotAvailableException] {}
        }

        $rowCondition = New-Object Windows.Automation.PropertyCondition(
            [Windows.Automation.AutomationElement]::ControlTypeProperty,
            [Windows.Automation.ControlType]::ListItem
        )
        $rowElements = $root.FindAll([Windows.Automation.TreeScope]::Descendants, $rowCondition)
        $rows = New-Object System.Collections.Generic.List[object]
        foreach ($rowElement in $rowElements) {
            try {
                $name = [string]$rowElement.Current.Name
                $selected = $false
                $selectionPattern = $null
                if ($rowElement.TryGetCurrentPattern([Windows.Automation.SelectionItemPattern]::Pattern, [ref]$selectionPattern)) {
                    $selected = [bool]$selectionPattern.Current.IsSelected
                }
                $rows.Add([pscustomobject]@{ Name = $name; Selected = $selected })
            } catch [Windows.Automation.ElementNotAvailableException] {}
        }

        $textCondition = New-Object Windows.Automation.PropertyCondition(
            [Windows.Automation.AutomationElement]::ControlTypeProperty,
            [Windows.Automation.ControlType]::Text
        )
        $textElements = $root.FindAll([Windows.Automation.TreeScope]::Descendants, $textCondition)
        $texts = New-Object System.Collections.Generic.List[string]
        foreach ($textElement in $textElements) {
            try {
                $name = [string]$textElement.Current.Name
                if (-not [string]::IsNullOrEmpty($name) -and -not $texts.Contains($name)) {
                    $texts.Add($name)
                }
            } catch [Windows.Automation.ElementNotAvailableException] {}
        }

        $snapshot.Edits = $editValues.ToArray()
        $snapshot.Rows = $rows.ToArray()
        $snapshot.Texts = $texts.ToArray()
    } catch [Windows.Automation.ElementNotAvailableException] {
        return $snapshot
    } catch [System.Runtime.InteropServices.COMException] {
        return $snapshot
    }
    return $snapshot
}

function Initialize-PaletteOcr {
    if ($script:ocrInitialized) { return }
    Add-Type -AssemblyName System.Runtime.WindowsRuntime
    $null = [Windows.Media.Ocr.OcrEngine, Windows.Foundation, ContentType=WindowsRuntime]
    $null = [Windows.Graphics.Imaging.BitmapDecoder, Windows.Foundation, ContentType=WindowsRuntime]
    $null = [Windows.Storage.StorageFile, Windows.Foundation, ContentType=WindowsRuntime]
    $script:ocrAwaitMethod = ([System.WindowsRuntimeSystemExtensions].GetMethods() | Where-Object {
        $_.Name -eq 'AsTask' -and
        $_.GetParameters().Count -eq 1 -and
        $_.GetParameters()[0].ParameterType.Name -eq 'IAsyncOperation`1'
    } | Select-Object -First 1)
    if ($null -eq $script:ocrAwaitMethod) {
        throw 'Could not resolve the WinRT async helper for preview OCR.'
    }
    $engine = [Windows.Media.Ocr.OcrEngine]::TryCreateFromUserProfileLanguages()
    if ($null -eq $engine) {
        throw 'Windows OCR has no recognizer for the current user profile languages.'
    }
    $script:ocrEngine = $engine
    $script:ocrInitialized = $true
}

function Await-WinRtOperation($Operation, [Type]$ResultType) {
    $task = $script:ocrAwaitMethod.MakeGenericMethod($ResultType).Invoke($null, @($Operation))
    [void]$task.Wait(-1)
    return $task.Result
}

function Get-PaletteOcrText([IntPtr]$Window, [string]$ImagePath) {
    Initialize-PaletteOcr
    $rect = New-Object QueryModesTrace+Rect
    if (-not [QueryModesTrace]::GetWindowRect($Window, [ref]$rect)) {
        throw 'Palette bounds unavailable for preview OCR.'
    }
    $width = $rect.Right - $rect.Left
    $height = $rect.Bottom - $rect.Top
    if ($width -le 0 -or $height -le 0) {
        throw 'Palette bounds were empty for preview OCR.'
    }
    $image = New-Object Drawing.Bitmap($width, $height)
    $graphics = [Drawing.Graphics]::FromImage($image)
    try {
        $graphics.CopyFromScreen($rect.Left, $rect.Top, 0, 0, $image.Size)
        if (Test-Path -LiteralPath $ImagePath) {
            Remove-Item -LiteralPath $ImagePath -Force -ErrorAction SilentlyContinue
        }
        $image.Save($ImagePath, [Drawing.Imaging.ImageFormat]::Png)
        $script:frameCapturedForPreview = $true
    } finally {
        $graphics.Dispose()
        $image.Dispose()
    }
    $file = Await-WinRtOperation ([Windows.Storage.StorageFile]::GetFileFromPathAsync($ImagePath)) ([Windows.Storage.StorageFile])
    $stream = Await-WinRtOperation ($file.OpenAsync([Windows.Storage.FileAccessMode]::Read)) ([Windows.Storage.Streams.IRandomAccessStream])
    try {
        $decoder = Await-WinRtOperation ([Windows.Graphics.Imaging.BitmapDecoder]::CreateAsync($stream)) ([Windows.Graphics.Imaging.BitmapDecoder])
        $softwareBitmap = Await-WinRtOperation ($decoder.GetSoftwareBitmapAsync()) ([Windows.Graphics.Imaging.SoftwareBitmap])
        $result = Await-WinRtOperation ($script:ocrEngine.RecognizeAsync($softwareBitmap)) ([Windows.Media.Ocr.OcrResult])
        return [string]$result.Text
    } finally {
        $stream.Dispose()
    }
}

function Test-OcrToken([string]$Text, [string]$Expected) {
    if ($null -eq $Text) { return $false }
    $pattern = '(?<![0-9A-Za-z])' + [regex]::Escape($Expected) + '(?![0-9A-Za-z])'
    return [regex]::IsMatch($Text, $pattern)
}

function Wait-FileResult(
    [int]$ProcessId,
    [IntPtr]$Window,
    [string]$ExpectedQuery,
    [string]$ExpectedRow,
    [int]$TimeoutMs,
    [Diagnostics.Stopwatch]$Timer
) {
    $lastSnapshot = $null
    do {
        if ($null -ne $app -and $app.HasExited) {
            return [pscustomobject]@{
                Success = $false
                ElapsedMs = $null
                Snapshot = $lastSnapshot
                Failure = "Candidate exited with code $($app.ExitCode) while waiting for '$ExpectedRow'."
            }
        }
        $snapshot = Read-PaletteSnapshot $Window
        if ($snapshot.Available) {
            $lastSnapshot = $snapshot
            $rows = @($snapshot.Rows)
            $edits = @($snapshot.Edits)
            if (
                $rows.Count -eq 1 -and
                $rows[0].Name -ceq $ExpectedRow -and
                $rows[0].Selected -and
                $edits -ccontains $ExpectedQuery
            ) {
                return [pscustomobject]@{
                    Success = $true
                    ElapsedMs = $Timer.Elapsed.TotalMilliseconds
                    Snapshot = $snapshot
                    Failure = $null
                }
            }
        }
        Start-Sleep -Milliseconds 2
    } while ($Timer.ElapsedMilliseconds -lt $TimeoutMs)

    $rowNames = if ($null -ne $lastSnapshot) { @($lastSnapshot.Rows | ForEach-Object { $_.Name }) } else { @() }
    $rowSummary = if ($rowNames.Count -gt 0) { $rowNames -join ' | ' } else { '<none>' }
    $editSummary = if ($null -ne $lastSnapshot -and @($lastSnapshot.Edits).Count -gt 0) {
        @($lastSnapshot.Edits) -join ' | '
    } else {
        '<none>'
    }
    $textSummary = if ($null -ne $lastSnapshot -and @($lastSnapshot.Texts).Count -gt 0) {
        @($lastSnapshot.Texts) -join ' | '
    } else {
        '<none>'
    }
    return [pscustomobject]@{
        Success = $false
        ElapsedMs = $null
        Snapshot = $lastSnapshot
        Failure = "Expected unique selected accessible row '$ExpectedRow' for query '$ExpectedQuery' within $TimeoutMs ms. Observed rows [$rowSummary]; edits [$editSummary]; texts [$textSummary]."
    }
}

function Wait-CalcPreview(
    [int]$ProcessId,
    [IntPtr]$Window,
    [string]$ExpectedQuery,
    [string]$ExpectedPreview,
    [int]$TimeoutMs,
    [Diagnostics.Stopwatch]$Timer,
    [string]$OcrImagePath
) {
    $lastSnapshot = $null
    $lastOcrText = $null
    $lastOcrError = $null
    $lastOcrAt = -1000
    do {
        if ($null -ne $app -and $app.HasExited) {
            return [pscustomobject]@{
                Success = $false
                Method = $null
                ElapsedMs = $null
                Snapshot = $lastSnapshot
                OcrText = $lastOcrText
                Failure = "Candidate exited with code $($app.ExitCode) while waiting for preview '$ExpectedPreview'."
            }
        }
        $snapshot = Read-PaletteSnapshot $Window
        if ($snapshot.Available) {
            $lastSnapshot = $snapshot
            $edits = @($snapshot.Edits)
            $texts = @($snapshot.Texts)
            if ($edits -ccontains $ExpectedQuery) {
                if ($texts -ccontains $ExpectedPreview) {
                    return [pscustomobject]@{
                        Success = $true
                        Method = 'uia-text'
                        ElapsedMs = $Timer.Elapsed.TotalMilliseconds
                        Snapshot = $snapshot
                        OcrText = $lastOcrText
                        Failure = $null
                    }
                }
                if (($Timer.Elapsed.TotalMilliseconds - $lastOcrAt) -ge 120) {
                    $lastOcrAt = $Timer.Elapsed.TotalMilliseconds
                    try {
                        $lastOcrText = Get-PaletteOcrText $Window $OcrImagePath
                        $lastOcrError = $null
                        if (Test-OcrToken $lastOcrText $ExpectedPreview) {
                            return [pscustomobject]@{
                                Success = $true
                                Method = 'frame-ocr'
                                ElapsedMs = $Timer.Elapsed.TotalMilliseconds
                                Snapshot = $snapshot
                                OcrText = $lastOcrText
                                Failure = $null
                            }
                        }
                    } catch {
                        $lastOcrError = $_.Exception.Message
                    }
                }
            }
        }
        Start-Sleep -Milliseconds 25
    } while ($Timer.ElapsedMilliseconds -lt $TimeoutMs)

    $editSummary = if ($null -ne $lastSnapshot -and @($lastSnapshot.Edits).Count -gt 0) {
        @($lastSnapshot.Edits) -join ' | '
    } else {
        '<none>'
    }
    $textSummary = if ($null -ne $lastSnapshot -and @($lastSnapshot.Texts).Count -gt 0) {
        @($lastSnapshot.Texts) -join ' | '
    } else {
        '<none>'
    }
    $lastOcrSummary = if ($null -ne $lastOcrText) { $lastOcrText } else { '<none>' }
    $ocrErrorSummary = if ($null -ne $lastOcrError) { $lastOcrError } else { '<none>' }
    return [pscustomobject]@{
        Success = $false
        Method = $null
        ElapsedMs = $null
        Snapshot = $lastSnapshot
        OcrText = $lastOcrText
        Failure = "Expected preview '$ExpectedPreview' for query '$ExpectedQuery' within $TimeoutMs ms (UIA texts [$textSummary]; OCR [$lastOcrSummary]; OCR error [$ocrErrorSummary]; edits [$editSummary])."
    }
}

function Wait-PaletteHidden([IntPtr]$Window, [int]$TimeoutMs) {
    $timer = [Diagnostics.Stopwatch]::StartNew()
    do {
        if (-not [QueryModesTrace]::IsWindowVisible($Window)) {
            return $timer.Elapsed.TotalMilliseconds
        }
        [Windows.Forms.Application]::DoEvents()
        [Threading.Thread]::Yield() | Out-Null
    } while ($timer.ElapsedMilliseconds -lt $TimeoutMs)
    return $null
}

try {
    $oldDpi = [QueryModesTrace]::SetThreadDpiAwarenessContext([IntPtr](-4))
    $dpiCaptured = $true
    if (-not [QueryModesTrace]::GetCursorPos([ref]$oldCursor)) {
        throw 'Could not read the current cursor position.'
    }
    $cursorCaptured = $true

    $fixture = New-Object Windows.Forms.Form
    $fixture.Text = 'Commandeer query-modes fixture'
    $fixture.FormBorderStyle = [Windows.Forms.FormBorderStyle]::None
    $fixture.StartPosition = [Windows.Forms.FormStartPosition]::Manual
    $fixture.TopMost = $true
    $fixture.ShowInTaskbar = $false
    $screenPoint = New-Object Drawing.Point -ArgumentList $oldCursor.X, $oldCursor.Y
    $screen = [Windows.Forms.Screen]::FromPoint($screenPoint)
    $fixture.Bounds = $screen.WorkingArea
    $fixture.BackColor = [Drawing.Color]::FromArgb(46, 52, 68)
    $editor = New-Object Windows.Forms.TextBox
    $editor.Location = New-Object Drawing.Point(24, 24)
    $editor.Width = 260
    $fixture.Controls.Add($editor)
    $fixture.Show()
    $fixture.Activate()
    $editor.Focus() | Out-Null
    [Windows.Forms.Application]::DoEvents()
    [void][QueryModesTrace]::SetCursorPos(($fixture.Right - 32), ($fixture.Bottom - 32))
    Ensure-FixtureForeground $fixture
    Assert-FixtureForeground | Out-Null

    $previousProfileRoot = $env:COMMANDEER_PROFILE_ROOT
    $env:COMMANDEER_PROFILE_ROOT = $profileRoot
    try {
        $app = Start-Process -FilePath $executablePath -WorkingDirectory $outputPath -PassThru
    } finally {
        if ($null -eq $previousProfileRoot) {
            Remove-Item Env:\COMMANDEER_PROFILE_ROOT -ErrorAction SilentlyContinue
        } else {
            $env:COMMANDEER_PROFILE_ROOT = $previousProfileRoot
        }
    }
    $startedProcessId = $app.Id
    $report.ProcessId = $startedProcessId
    if ($StartupDelayMs -gt 0) { Start-Sleep -Milliseconds $StartupDelayMs }
    if ($app.HasExited) { throw "Candidate exited at startup with code $($app.ExitCode)." }
    Ensure-FixtureForeground $fixture
    $fixture.TopMost = $false
    [Windows.Forms.Application]::DoEvents()
    Assert-FixtureForeground | Out-Null
    if ($editor.Text -ne '') {
        throw 'The controlled fixture editor was not empty before the harness opened the palette.'
    }

    $openTimer = [Diagnostics.Stopwatch]::StartNew()
    [QueryModesTrace]::SendCtrlSpace()
    $paletteWindow = Wait-CandidatePalette $startedProcessId $OpenTimeoutMs
    $openMs = $openTimer.Elapsed.TotalMilliseconds
    if ($paletteWindow -eq [IntPtr]::Zero) {
        throw "The palette did not take visible candidate foreground within $OpenTimeoutMs ms."
    }
    Start-Sleep -Milliseconds 50
    [Windows.Forms.Application]::DoEvents()
    Assert-CandidateForeground $startedProcessId $paletteWindow | Out-Null
    $report.PaletteWindowHandle = [int64]$paletteWindow
    $report.PaletteForegroundMs = Round-Ms $openMs
    $report.Dpi = [QueryModesTrace]::GetDpiForWindow($paletteWindow)

    # Scenario 1: @find yields one unique selected synthetic file row.
    $activeScenario = [ordered]@{
        Scenario = 'find-first-unique-synthetic-result'
        Query = "@find $firstToken"
        ExpectedRow = $firstLabel
        EnterSent = $false
        ClipboardUsed = $false
    }
    Assert-CandidateForeground $startedProcessId $paletteWindow | Out-Null
    $firstQuery = "@find $firstToken"
    $firstTimer = [Diagnostics.Stopwatch]::StartNew()
    [QueryModesTrace]::SendUnicode($firstQuery)
    $firstSendDuration = $firstTimer.Elapsed.TotalMilliseconds
    Assert-CandidateForeground $startedProcessId $paletteWindow | Out-Null
    $firstObserved = Wait-FileResult $startedProcessId $paletteWindow $firstQuery $firstLabel $QueryTimeoutMs $firstTimer
    if (-not $firstObserved.Success) { throw $firstObserved.Failure }
    Assert-CandidateForeground $startedProcessId $paletteWindow | Out-Null
    $firstRows = @($firstObserved.Snapshot.Rows)
    $firstNames = @($firstRows | ForEach-Object { $_.Name })
    $firstSelected = @($firstRows | Where-Object { $_.Selected } | ForEach-Object { $_.Name })
    $firstUnique = ($firstRows.Count -eq 1 -and $firstRows[0].Name -ceq $firstLabel -and $firstRows[0].Selected)
    if (-not $firstUnique) {
        throw "The first @find observation was not a unique selected synthetic row. Rows: [$($firstNames -join ' | ')]."
    }
    $firstFixtureEmpty = ($editor.Text -eq '')
    if (-not $firstFixtureEmpty) {
        throw 'The first query reached the controlled fixture editor instead of only the palette.'
    }
    $activeScenario.QueryObserved = (@($firstObserved.Snapshot.Edits) -ccontains $firstQuery)
    $activeScenario.AccessibleRows = $firstNames
    $activeScenario.SelectedRow = if ($firstSelected.Count -eq 1) { $firstSelected[0] } else { $null }
    $activeScenario.UniqueSyntheticResult = $firstUnique
    $activeScenario.FixtureEditorEmpty = $firstFixtureEmpty
    $activeScenario.DispatchSendDurationMs = Round-Ms $firstSendDuration
    $activeScenario.QueryDispatchToFirstAccessibleCorrectRowMs = Round-Ms $firstObserved.ElapsedMs
    $activeScenario.AfterDispatchToAccessibleRowMs = Round-Ms ([Math]::Max(0, $firstObserved.ElapsedMs - $firstSendDuration))
    $activeScenario.Passed = $true
    $results.Add([pscustomobject]$activeScenario)
    $activeScenario = $null

    # Scenario 2: replace the query quickly with another synthetic file query.
    $activeScenario = [ordered]@{
        Scenario = 'find-rapid-query-change-correct-visible-result'
        PreviousRow = $firstLabel
        Query = "@find $secondToken"
        ExpectedRow = $secondLabel
        QueryChangeDelayMs = $QueryChangeDelayMs
        EnterSent = $false
        ClipboardUsed = $false
    }
    if ($QueryChangeDelayMs -gt 0) { Start-Sleep -Milliseconds $QueryChangeDelayMs }
    Assert-CandidateForeground $startedProcessId $paletteWindow | Out-Null
    $secondQuery = "@find $secondToken"
    $secondTimer = [Diagnostics.Stopwatch]::StartNew()
    [QueryModesTrace]::ReplaceText($secondQuery)
    $secondSendDuration = $secondTimer.Elapsed.TotalMilliseconds
    Assert-CandidateForeground $startedProcessId $paletteWindow | Out-Null
    $secondObserved = Wait-FileResult $startedProcessId $paletteWindow $secondQuery $secondLabel $QueryTimeoutMs $secondTimer
    if (-not $secondObserved.Success) { throw $secondObserved.Failure }
    Assert-CandidateForeground $startedProcessId $paletteWindow | Out-Null
    $secondRows = @($secondObserved.Snapshot.Rows)
    $secondNames = @($secondRows | ForEach-Object { $_.Name })
    $secondSelected = @($secondRows | Where-Object { $_.Selected } | ForEach-Object { $_.Name })
    $previousAbsent = -not ($secondNames -ccontains $firstLabel)
    $secondCorrect = ($secondRows.Count -eq 1 -and $secondRows[0].Name -ceq $secondLabel -and $secondRows[0].Selected -and $previousAbsent)
    if (-not $secondCorrect) {
        throw "The rapid @find query change did not show the correct synthetic row. Rows: [$($secondNames -join ' | ')]."
    }
    $secondFixtureEmpty = ($editor.Text -eq '')
    if (-not $secondFixtureEmpty) {
        throw 'The replacement query reached the controlled fixture editor instead of only the palette.'
    }
    $activeScenario.QueryObserved = (@($secondObserved.Snapshot.Edits) -ccontains $secondQuery)
    $activeScenario.AccessibleRows = $secondNames
    $activeScenario.SelectedRow = if ($secondSelected.Count -eq 1) { $secondSelected[0] } else { $null }
    $activeScenario.PreviousSyntheticRowAbsent = $previousAbsent
    $activeScenario.CorrectVisibleResult = $secondCorrect
    $activeScenario.FixtureEditorEmpty = $secondFixtureEmpty
    $activeScenario.DispatchSendDurationMs = Round-Ms $secondSendDuration
    $activeScenario.QueryDispatchToFirstAccessibleCorrectRowMs = Round-Ms $secondObserved.ElapsedMs
    $activeScenario.AfterDispatchToAccessibleRowMs = Round-Ms ([Math]::Max(0, $secondObserved.ElapsedMs - $secondSendDuration))
    $activeScenario.Passed = $true
    $results.Add([pscustomobject]$activeScenario)
    $activeScenario = $null

    # Scenario 3: @calc 6*7 shows the preview value 42.
    $activeScenario = [ordered]@{
        Scenario = 'calc-preview-shows-42'
        Query = '@calc 6*7'
        ExpectedPreview = '42'
        EnterSent = $false
        ClipboardUsed = $false
    }
    Assert-CandidateForeground $startedProcessId $paletteWindow | Out-Null
    $calcQuery = '@calc 6*7'
    $calcTimer = [Diagnostics.Stopwatch]::StartNew()
    [QueryModesTrace]::ReplaceText($calcQuery)
    $calcSendDuration = $calcTimer.Elapsed.TotalMilliseconds
    Assert-CandidateForeground $startedProcessId $paletteWindow | Out-Null
    $calcObserved = Wait-CalcPreview $startedProcessId $paletteWindow $calcQuery '42' $QueryTimeoutMs $calcTimer $script:calcPreviewImagePath
    if (-not $calcObserved.Success) { throw $calcObserved.Failure }
    Assert-CandidateForeground $startedProcessId $paletteWindow | Out-Null
    $calcTexts = @($calcObserved.Snapshot.Texts)
    $calcPreviewViaUia = ($calcObserved.Method -eq 'uia-text' -and $calcTexts -ccontains '42')
    $calcPreviewViaOcr = ($calcObserved.Method -eq 'frame-ocr' -and (Test-OcrToken $calcObserved.OcrText '42'))
    if (-not ($calcPreviewViaUia -or $calcPreviewViaOcr)) {
        throw "The calc preview was not observed as '42' via UIA text or OCR."
    }
    $calcFixtureEmpty = ($editor.Text -eq '')
    if (-not $calcFixtureEmpty) {
        throw 'The calc query reached the controlled fixture editor instead of only the palette.'
    }
    $activeScenario.QueryObserved = (@($calcObserved.Snapshot.Edits) -ccontains $calcQuery)
    $activeScenario.PreviewVerificationMethod = $calcObserved.Method
    $activeScenario.AccessiblePreviewObserved = $calcPreviewViaUia
    $activeScenario.OcrPreviewObserved = $calcPreviewViaOcr
    $activeScenario.OcrText = $calcObserved.OcrText
    if ($calcPreviewViaOcr) {
        $activeScenario.PreviewFrameFile = [IO.Path]::GetFileName($script:calcPreviewImagePath)
    }
    $activeScenario.AccessibleTexts = $calcTexts
    $activeScenario.AccessibleRows = @($calcObserved.Snapshot.Rows | ForEach-Object { $_.Name })
    $activeScenario.FixtureEditorEmpty = $calcFixtureEmpty
    $activeScenario.DispatchSendDurationMs = Round-Ms $calcSendDuration
    $activeScenario.QueryDispatchToFirstAccessibleCorrectPreviewMs = if ($calcPreviewViaUia) { Round-Ms $calcObserved.ElapsedMs } else { $null }
    $activeScenario.QueryDispatchToPreviewVerificationMs = Round-Ms $calcObserved.ElapsedMs
    $activeScenario.AfterDispatchToPreviewObservationMs = Round-Ms ([Math]::Max(0, $calcObserved.ElapsedMs - $calcSendDuration))
    $activeScenario.Passed = $true
    $results.Add([pscustomobject]$activeScenario)
    $activeScenario = $null

    # Scenario 4: Escape hides the palette and returns foreground to the fixture.
    $activeScenario = [ordered]@{
        Scenario = 'escape-hides-palette'
        EnterSent = $false
        ClipboardUsed = $false
    }
    Assert-CandidateForeground $startedProcessId $paletteWindow | Out-Null
    [QueryModesTrace]::SendKey(0x1B)
    $hiddenMs = Wait-PaletteHidden $paletteWindow $HideTimeoutMs
    $hidden = ($null -ne $hiddenMs)
    if (-not $hidden) {
        throw "Escape did not hide the palette within $HideTimeoutMs ms."
    }
    $returnedToFixture = Wait-FixtureForeground $HideTimeoutMs
    if (-not $returnedToFixture) {
        Ensure-FixtureForeground $fixture
    }
    $activeScenario.HiddenAfterEscape = $hidden
    $activeScenario.HiddenAfterEscapeMs = Round-Ms $hiddenMs
    $activeScenario.ReturnedToFixture = $returnedToFixture
    $activeScenario.FixtureEditorEmpty = ($editor.Text -eq '')
    $activeScenario.CandidateProcessAlive = (-not $app.HasExited)
    if (-not $returnedToFixture) {
        throw "The controlled fixture did not regain foreground within $HideTimeoutMs ms after Escape."
    }
    if ($editor.Text -ne '') {
        throw 'The controlled fixture editor was not empty after Escape.'
    }
    if ($app.HasExited) {
        throw "Candidate exited after Escape with code $($app.ExitCode)."
    }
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
    $failure = $_
} finally {
    if ($null -ne $app) {
        try {
            if (-not $app.HasExited) {
                $app.Kill()
                [void]$app.WaitForExit(3000)
            }
        } catch {}
        try { $app.Dispose() } catch {}
    }
    if ($null -ne $fixture) {
        try { $fixture.Dispose() } catch {}
    }
    if ($cursorCaptured) {
        try { [void][QueryModesTrace]::SetCursorPos($oldCursor.X, $oldCursor.Y) } catch {}
    }
    if ($dpiCaptured) {
        try { [void][QueryModesTrace]::SetThreadDpiAwarenessContext($oldDpi) } catch {}
    }
}

$report.Scenarios = $results.ToArray()
$report.PaintedFrameCaptured = [bool]$script:frameCapturedForPreview
if ($script:frameCapturedForPreview) {
    $report.CalcPreviewFrame = [IO.Path]::GetFileName($script:calcPreviewImagePath)
}
$report.Error = if ($null -ne $failure) { $failure.Exception.Message } else { $null }
$report.FinishedAt = (Get-Date).ToString('o')
$json = $report | ConvertTo-Json -Depth 10
[IO.File]::WriteAllText($reportPath, $json, (New-Object Text.UTF8Encoding $false))

Write-Output "Report: $reportPath"
Write-Output "Profile fixture root: $profileRoot"
Write-Output "Synthetic files: $firstLabel, $secondLabel"
$results | ForEach-Object { Write-Output $_ }
if ($null -ne $failure) { throw $failure }
