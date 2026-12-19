param(
    [Parameter(Mandatory)][string]$Executable,
    [string]$OutputDirectory,
    [switch]$AllowClipboardAndSave,
    [ValidateRange(0, 60000)][int]$StartupDelayMs = 4000,
    [ValidateRange(100, 60000)][int]$CaptureTimeoutMs = 5000
)

# Windows GPUI capture smoke harness.
# Default run: Insert capture, synthetic selection, Escape cancel, second fresh capture, Escape cancel.
# Clipboard/PNG/save checks run only with -AllowClipboardAndSave. No desktop frame is saved by the harness.

$ErrorActionPreference = 'Stop'
$executablePath = (Resolve-Path -LiteralPath $Executable).Path
if (-not (Test-Path -LiteralPath $executablePath -PathType Leaf)) {
    throw "Candidate executable not found: $Executable"
}
if (Get-Process -Name ([IO.Path]::GetFileNameWithoutExtension($executablePath)) -ErrorAction SilentlyContinue) {
    throw 'Close other instances of the candidate executable before running the capture harness.'
}
if ([string]::IsNullOrWhiteSpace($OutputDirectory)) {
    $OutputDirectory = Join-Path ([IO.Path]::GetTempPath()) ('commandeer-capture-run-' + [guid]::NewGuid().ToString('N'))
}
New-Item -ItemType Directory -Path $OutputDirectory -Force | Out-Null
$outputPath = (Resolve-Path -LiteralPath $OutputDirectory).Path
$captureDirectory = Join-Path $outputPath ('captures-' + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $captureDirectory -Force | Out-Null
$reportPath = Join-Path $outputPath 'capture-report.json'

Add-Type -AssemblyName System.Windows.Forms, System.Drawing
if (-not ('CaptureTrace' -as [type])) {
    Add-Type -TypeDefinition @'
using System;
using System.Collections.Generic;
using System.Runtime.InteropServices;

public static class CaptureTrace {
    [StructLayout(LayoutKind.Sequential)]
    public struct Rect { public int Left, Top, Right, Bottom; }

    [StructLayout(LayoutKind.Sequential)]
    public struct Point { public int X, Y; }

    public delegate bool EnumWindowsProc(IntPtr window, IntPtr state);

    [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
    [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr window, out uint process);
    [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr window, out Rect rectangle);
    [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr window);
    [DllImport("user32.dll")] public static extern bool EnumWindows(EnumWindowsProc callback, IntPtr state);
    [DllImport("user32.dll")] public static extern IntPtr SetThreadDpiAwarenessContext(IntPtr context);
    [DllImport("user32.dll")] public static extern IntPtr WindowFromPoint(Point point);
    [DllImport("user32.dll")] public static extern void keybd_event(byte key, byte scan, uint flags, IntPtr extra);
    [DllImport("user32.dll")] public static extern void mouse_event(uint flags, uint x, uint y, uint data, IntPtr extra);
    [DllImport("user32.dll")] public static extern bool GetCursorPos(out Point point);
    [DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
    [DllImport("user32.dll")] public static extern int GetSystemMetrics(int index);
    [DllImport("dwmapi.dll")] public static extern int DwmGetWindowAttribute(IntPtr window, int attribute, out int value, int size);
    [DllImport("user32.dll", SetLastError = true)] public static extern bool OpenClipboard(IntPtr owner);
    [DllImport("user32.dll")] public static extern bool CloseClipboard();
    [DllImport("user32.dll", SetLastError = true)] public static extern IntPtr GetClipboardData(uint format);
    [DllImport("user32.dll", SetLastError = true)] public static extern bool IsClipboardFormatAvailable(uint format);
    [DllImport("kernel32.dll", SetLastError = true)] public static extern IntPtr GlobalLock(IntPtr handle);
    [DllImport("kernel32.dll")] public static extern bool GlobalUnlock(IntPtr handle);

    public static void Key(byte key, bool up) {
        keybd_event(key, 0, up ? 2u : 0u, IntPtr.Zero);
    }

    public static void MouseDown() {
        mouse_event(2u, 0u, 0u, 0u, IntPtr.Zero);
    }

    public static void MouseUp() {
        mouse_event(4u, 0u, 0u, 0u, IntPtr.Zero);
    }

    public static uint Owner(IntPtr window) {
        uint process;
        GetWindowThreadProcessId(window, out process);
        return process;
    }

    public static IntPtr[] WindowsOf(uint processId) {
        List<IntPtr> windows = new List<IntPtr>();
        EnumWindows(delegate(IntPtr window, IntPtr state) {
            uint process;
            GetWindowThreadProcessId(window, out process);
            if (process == processId) { windows.Add(window); }
            return true;
        }, IntPtr.Zero);
        return windows.ToArray();
    }

    public static int Cloaked(IntPtr window, out int error) {
        int value = 0;
        // DWMWA_CLOAKED (14) queries state. DWMWA_CLOAK (13) only sets it.
        error = DwmGetWindowAttribute(window, 14, out value, 4);
        if (error != 0) { return -1; }
        return value != 0 ? 1 : 0;
    }

    public static bool ClipboardHasFormat(uint format) {
        return IsClipboardFormatAvailable(format);
    }

    public static string ReadClipboardText(out int error) {
        error = 0;
        bool opened = false;
        for (int attempt = 0; attempt < 25 && !opened; attempt++) {
            opened = OpenClipboard(IntPtr.Zero);
            if (!opened) { System.Threading.Thread.Sleep(10); }
        }
        if (!opened) {
            error = Marshal.GetLastWin32Error();
            return null;
        }
        try {
            IntPtr handle = GetClipboardData(13u);
            if (handle == IntPtr.Zero) {
                error = Marshal.GetLastWin32Error();
                return null;
            }
            IntPtr pointer = GlobalLock(handle);
            if (pointer == IntPtr.Zero) {
                error = Marshal.GetLastWin32Error();
                return null;
            }
            try { return Marshal.PtrToStringUni(pointer); }
            finally { GlobalUnlock(handle); }
        } finally {
            CloseClipboard();
        }
    }
}
'@
}

$fixtureColorFirst = [Drawing.Color]::FromArgb(30, 70, 190)
$fixtureColorSecond = [Drawing.Color]::FromArgb(200, 70, 30)
$swatchColor = [Drawing.Color]::FromArgb(240, 192, 64)
$script:mouseDown = $false
$script:altDown = $false
$app = $null
$fixture = $null
$startedProcessId = $null
$oldDpi = [IntPtr]::Zero
$oldCursor = New-Object CaptureTrace+Point
$cursorCaptured = $false
$results = New-Object System.Collections.Generic.List[object]
$activeScenario = $null
$failure = $null

$report = [ordered]@{
    Harness = 'native/bench/windows-capture.ps1'
    Executable = $executablePath
    ProcessId = $null
    CaptureDirectory = $captureDirectory
    ClipboardAndSaveEnabled = [bool]$AllowClipboardAndSave
    PresentationTimingProven = $false
    TimingNote = 'Uncloak and foreground timestamps are polled Win32/DWM observations, not proof of the first presented frame.'
    StartedAt = (Get-Date).ToString('o')
    Scenarios = @()
    ScreenshotFiles = @()
    Error = $null
}

function Send-Key([byte]$Key) {
    [CaptureTrace]::Key($Key, $false)
    try {
        Start-Sleep -Milliseconds 10
    } finally {
        [CaptureTrace]::Key($Key, $true)
    }
}

function Wait-Foreground([int]$ProcessId, [int]$TimeoutMs = 2000) {
    $timer = [Diagnostics.Stopwatch]::StartNew()
    do {
        $window = [CaptureTrace]::GetForegroundWindow()
        if ([CaptureTrace]::Owner($window) -eq [uint32]$ProcessId) { return $window }
        [Windows.Forms.Application]::DoEvents()
        [Threading.Thread]::Yield() | Out-Null
    } while ($timer.ElapsedMilliseconds -lt $TimeoutMs)
    return [IntPtr]::Zero
}

function Assert-FixtureForeground {
    $foreground = [CaptureTrace]::GetForegroundWindow()
    $owner = [CaptureTrace]::Owner($foreground)
    if ($owner -ne [uint32]$PID) {
        throw "Fixture does not own the foreground before input (owner pid $owner, expected $PID)."
    }
    return $foreground
}

function Assert-CandidateForeground([int]$ProcessId, [IntPtr]$Overlay) {
    $foreground = [CaptureTrace]::GetForegroundWindow()
    $owner = [CaptureTrace]::Owner($foreground)
    if ($owner -ne [uint32]$ProcessId) {
        throw "Candidate does not own the foreground before input (owner pid $owner, expected $ProcessId)."
    }
    if ($foreground -ne $Overlay) {
        throw "Foreground window $foreground is not the capture overlay $Overlay before input."
    }
    return $foreground
}

function Ensure-FixtureForeground($Form) {
    if ([CaptureTrace]::Owner([CaptureTrace]::GetForegroundWindow()) -eq [uint32]$PID) { return }
    $Form.Activate()
    [Windows.Forms.Application]::DoEvents()
    if ([CaptureTrace]::Owner([CaptureTrace]::GetForegroundWindow()) -ne [uint32]$PID) {
        $point = New-Object CaptureTrace+Point
        $point.X = $Form.Left + [int]($Form.Width / 2)
        $point.Y = $Form.Top + [int]($Form.Height / 2)
        if ([CaptureTrace]::Owner([CaptureTrace]::WindowFromPoint($point)) -eq [uint32]$PID) {
            if (-not [CaptureTrace]::SetCursorPos($point.X, $point.Y)) {
                throw 'Could not position the cursor to focus the fixture.'
            }
            [CaptureTrace]::MouseDown()
            [CaptureTrace]::MouseUp()
            [Windows.Forms.Application]::DoEvents()
        }
    }
    if ((Wait-Foreground $PID 2000) -eq [IntPtr]::Zero) {
        throw 'The fixture could not take foreground.'
    }
    Assert-FixtureForeground | Out-Null
}

function Set-FixtureColor($Form, $Color) {
    $Form.BackColor = $Color
    $Form.Invalidate()
    $Form.Update()
    [Windows.Forms.Application]::DoEvents()
    Start-Sleep -Milliseconds 120
    [Windows.Forms.Application]::DoEvents()
}

function Get-CandidateOverlay([int]$ProcessId) {
    $virtualLeft = [CaptureTrace]::GetSystemMetrics(76)
    $virtualTop = [CaptureTrace]::GetSystemMetrics(77)
    $virtualWidth = [CaptureTrace]::GetSystemMetrics(78)
    $virtualHeight = [CaptureTrace]::GetSystemMetrics(79)
    $foreground = [CaptureTrace]::GetForegroundWindow()
    $foregroundOwner = [CaptureTrace]::Owner($foreground)
    $candidates = @()
    foreach ($window in [CaptureTrace]::WindowsOf([uint32]$ProcessId)) {
        $rect = New-Object CaptureTrace+Rect
        if (-not [CaptureTrace]::GetWindowRect($window, [ref]$rect)) { continue }
        $visible = [CaptureTrace]::IsWindowVisible($window)
        $cloakError = 0
        $cloakState = [CaptureTrace]::Cloaked($window, [ref]$cloakError)
        $cloakText = if ($cloakState -lt 0) {
            'DwmError(0x{0:X8})' -f $cloakError
        } elseif ($cloakState -eq 1) {
            'Cloaked'
        } else {
            'Uncloaked'
        }
        $width = $rect.Right - $rect.Left
        $height = $rect.Bottom - $rect.Top
        $candidates += [pscustomobject]@{
            Hwnd = $window
            Visible = $visible
            CloakState = $cloakText
            Cloaked = ($cloakState -eq 1)
            Left = $rect.Left
            Top = $rect.Top
            Width = $width
            Height = $height
            MatchesVirtualScreen = (
                $rect.Left -eq $virtualLeft -and
                $rect.Top -eq $virtualTop -and
                $width -eq $virtualWidth -and
                $height -eq $virtualHeight
            )
            Area = [int64]$width * [int64]$height
            IsForeground = ($foreground -eq $window)
        }
    }
    $visibleCandidates = @($candidates | Where-Object { $_.Visible })
    $overlay = $visibleCandidates | Where-Object { $_.MatchesVirtualScreen } | Select-Object -First 1
    if ($null -eq $overlay) {
        $overlay = $visibleCandidates | Sort-Object Area -Descending | Select-Object -First 1
    }
    return [pscustomobject]@{
        Overlay = $overlay
        VisibleCandidateCount = ($visibleCandidates | Measure-Object).Count
        Foreground = $foreground
        ForegroundOwner = $foregroundOwner
    }
}

function Wait-OverlayReady(
    [int]$ProcessId,
    [int]$TimeoutMs,
    [string]$Label,
    [Diagnostics.Stopwatch]$Timer
) {
    $timer = $Timer
    $visibleMs = $null
    $uncloakedMs = $null
    $foregroundMs = $null
    $sawCloaked = $false
    $lastState = $null
    $exitFailure = $null
    while ($timer.ElapsedMilliseconds -lt $TimeoutMs) {
        [Windows.Forms.Application]::DoEvents()
        if ($null -ne $app -and $app.HasExited) {
            $exitFailure = "Candidate exited with code $($app.ExitCode) before the $Label overlay became ready."
            break
        }
        $state = Get-CandidateOverlay $ProcessId
        $lastState = $state
        $overlay = $state.Overlay
        if ($null -ne $overlay) {
            if ($null -eq $visibleMs) { $visibleMs = $timer.ElapsedMilliseconds }
            if ($overlay.Visible -and $overlay.Cloaked) { $sawCloaked = $true }
            if ($overlay.Visible -and $overlay.CloakState -eq 'Uncloaked' -and $null -eq $uncloakedMs) {
                $uncloakedMs = $timer.ElapsedMilliseconds
            }
            $overlayIsForeground = ($overlay.IsForeground -and $state.ForegroundOwner -eq [uint32]$ProcessId)
            if ($overlay.Visible -and $overlay.CloakState -eq 'Uncloaked' -and $overlayIsForeground) {
                if ($null -eq $foregroundMs) { $foregroundMs = $timer.ElapsedMilliseconds }
                return [pscustomobject]@{
                    Success = $true
                    OverlayHandle = $overlay.Hwnd
                    SawDwmCloakedWhileWaiting = $sawCloaked
                    FinalDwmCloakState = $overlay.CloakState
                    ForegroundOwner = $state.ForegroundOwner
                    ForegroundOwnerMatchesCandidate = ($state.ForegroundOwner -eq [uint32]$ProcessId)
                    ForegroundHwndMatchesOverlay = $overlay.IsForeground
                    FocusOk = $true
                    FirstVisibleObservedMs = $visibleMs
                    UncloakedObservedMs = $uncloakedMs
                    ForegroundObservedMs = $foregroundMs
                    Failure = $null
                }
            }
        }
        Start-Sleep -Milliseconds 5
    }
    $overlay = if ($null -ne $lastState) { $lastState.Overlay } else { $null }
    $foregroundOwner = if ($null -ne $lastState) {
        $lastState.ForegroundOwner
    } else {
        [CaptureTrace]::Owner([CaptureTrace]::GetForegroundWindow())
    }
    $cloakState = if ($null -ne $overlay) { $overlay.CloakState } else { 'NoVisibleCandidateWindow' }
    $foregroundMatchesOverlay = if ($null -ne $overlay) { $overlay.IsForeground } else { $false }
    if ($null -eq $exitFailure) {
        if ($null -eq $overlay) {
            $exitFailure = "$Label overlay did not become ready within $TimeoutMs ms. Actual DWM cloak state: $cloakState. Foreground owner: $foregroundOwner (candidate $ProcessId). FocusOk=False."
        } else {
            $exitFailure = "$Label overlay focus/DWM check failed within $TimeoutMs ms. Visible=$($overlay.Visible); Actual DWM cloak state: $cloakState; Foreground owner: $foregroundOwner (candidate $ProcessId); ForegroundMatchesOverlay=$foregroundMatchesOverlay; FocusOk=False."
        }
    }
    return [pscustomobject]@{
        Success = $false
        OverlayHandle = if ($null -ne $overlay) { $overlay.Hwnd } else { [IntPtr]::Zero }
        SawDwmCloakedWhileWaiting = $sawCloaked
        FinalDwmCloakState = $cloakState
        ForegroundOwner = $foregroundOwner
        ForegroundOwnerMatchesCandidate = ($foregroundOwner -eq [uint32]$ProcessId)
        ForegroundHwndMatchesOverlay = $foregroundMatchesOverlay
        FocusOk = $false
        FirstVisibleObservedMs = $visibleMs
        UncloakedObservedMs = $uncloakedMs
        ForegroundObservedMs = $foregroundMs
        Failure = $exitFailure
    }
}

function Add-ReadyFields($Scenario, $Ready) {
    $Scenario.SawDwmCloakedWhileWaiting = $Ready.SawDwmCloakedWhileWaiting
    $Scenario.FinalDwmCloakState = $Ready.FinalDwmCloakState
    $Scenario.FocusOk = $Ready.FocusOk
    $Scenario.ForegroundOwner = $Ready.ForegroundOwner
    $Scenario.ForegroundOwnerMatchesCandidate = $Ready.ForegroundOwnerMatchesCandidate
    $Scenario.ForegroundHwndMatchesOverlay = $Ready.ForegroundHwndMatchesOverlay
    $Scenario.FirstVisibleObservedMs = $Ready.FirstVisibleObservedMs
    $Scenario.UncloakedObservedMs = $Ready.UncloakedObservedMs
    $Scenario.ForegroundObservedMs = $Ready.ForegroundObservedMs
}

function Wait-OverlayHidden([IntPtr]$Overlay, [int]$TimeoutMs) {
    $timer = [Diagnostics.Stopwatch]::StartNew()
    do {
        [Windows.Forms.Application]::DoEvents()
        if (-not [CaptureTrace]::IsWindowVisible($Overlay)) {
            return $timer.ElapsedMilliseconds
        }
        Start-Sleep -Milliseconds 5
    } while ($timer.ElapsedMilliseconds -lt $TimeoutMs)
    return $null
}

function Invoke-SelectionDrag(
    [int]$ProcessId,
    [IntPtr]$Overlay,
    [int]$Left,
    [int]$Top,
    [int]$Right,
    [int]$Bottom
) {
    Assert-CandidateForeground $ProcessId $Overlay | Out-Null
    if (-not [CaptureTrace]::SetCursorPos($Left, $Top)) {
        throw "Could not move the cursor to ($Left, $Top)."
    }
    Start-Sleep -Milliseconds 40
    [Windows.Forms.Application]::DoEvents()
    Assert-CandidateForeground $ProcessId $Overlay | Out-Null
    $script:mouseDown = $true
    [CaptureTrace]::MouseDown()
    try {
        $steps = 16
        for ($step = 1; $step -le $steps; $step++) {
            $x = [int][Math]::Round($Left + ($Right - $Left) * $step / $steps)
            $y = [int][Math]::Round($Top + ($Bottom - $Top) * $step / $steps)
            if (-not [CaptureTrace]::SetCursorPos($x, $y)) {
                throw "Could not move the cursor to ($x, $y) during selection."
            }
            Start-Sleep -Milliseconds 12
        }
        Start-Sleep -Milliseconds 50
        Assert-CandidateForeground $ProcessId $Overlay | Out-Null
    } finally {
        [CaptureTrace]::MouseUp()
        $script:mouseDown = $false
    }
    Start-Sleep -Milliseconds 150
    [Windows.Forms.Application]::DoEvents()
}

function Invoke-AltClick([int]$ProcessId, [IntPtr]$Overlay, [int]$X, [int]$Y) {
    Assert-CandidateForeground $ProcessId $Overlay | Out-Null
    if (-not [CaptureTrace]::SetCursorPos($X, $Y)) {
        throw "Could not move the cursor to ($X, $Y)."
    }
    Start-Sleep -Milliseconds 50
    Assert-CandidateForeground $ProcessId $Overlay | Out-Null
    $script:altDown = $true
    [CaptureTrace]::Key(0x12, $false)
    try {
        Start-Sleep -Milliseconds 40
        Assert-CandidateForeground $ProcessId $Overlay | Out-Null
        $script:mouseDown = $true
        [CaptureTrace]::MouseDown()
        try {
            Start-Sleep -Milliseconds 30
            [CaptureTrace]::MouseUp()
            $script:mouseDown = $false
        } finally {
            if ($script:mouseDown) {
                [CaptureTrace]::MouseUp()
                $script:mouseDown = $false
            }
        }
        Start-Sleep -Milliseconds 30
    } finally {
        [CaptureTrace]::Key(0x12, $true)
        $script:altDown = $false
    }
}

function Read-ScreenPixel([int]$X, [int]$Y) {
    $bitmap = New-Object Drawing.Bitmap -ArgumentList 1, 1
    $graphics = [Drawing.Graphics]::FromImage($bitmap)
    try {
        $graphics.CopyFromScreen($X, $Y, 0, 0, (New-Object Drawing.Size -ArgumentList 1, 1))
        $pixel = $bitmap.GetPixel(0, 0)
        return [pscustomobject]@{ R = $pixel.R; G = $pixel.G; B = $pixel.B }
    } finally {
        $graphics.Dispose()
        $bitmap.Dispose()
    }
}

function Get-ScreenshotFiles([string]$Directory) {
    return @(Get-ChildItem -LiteralPath $Directory -File -Filter '*.png' | Sort-Object LastWriteTimeUtc, Name)
}

function Wait-NewScreenshot([string]$Directory, [int]$PreviousCount, [int]$TimeoutMs) {
    $timer = [Diagnostics.Stopwatch]::StartNew()
    do {
        $files = @(Get-ScreenshotFiles $Directory)
        if ($files.Count -gt $PreviousCount) { return $files[-1] }
        Start-Sleep -Milliseconds 25
    } while ($timer.ElapsedMilliseconds -lt $TimeoutMs)
    return $null
}

function Get-ScreenshotInfo(
    [string]$Path,
    [int]$SwatchX,
    [int]$SwatchY,
    [int]$BackgroundX,
    [int]$BackgroundY
) {
    $bitmap = New-Object Drawing.Bitmap -ArgumentList $Path
    try {
        $swatchPixel = $null
        $backgroundPixel = $null
        if ($SwatchX -ge 0 -and $SwatchX -lt $bitmap.Width -and $SwatchY -ge 0 -and $SwatchY -lt $bitmap.Height) {
            $swatchPixel = $bitmap.GetPixel($SwatchX, $SwatchY)
        }
        if ($BackgroundX -ge 0 -and $BackgroundX -lt $bitmap.Width -and $BackgroundY -ge 0 -and $BackgroundY -lt $bitmap.Height) {
            $backgroundPixel = $bitmap.GetPixel($BackgroundX, $BackgroundY)
        }
        return [pscustomobject]@{
            Width = $bitmap.Width
            Height = $bitmap.Height
            SwatchPixel = $swatchPixel
            BackgroundPixel = $backgroundPixel
        }
    } finally {
        $bitmap.Dispose()
    }
}

function Get-ColorHex($Color) {
    return '#{0:X2}{1:X2}{2:X2}' -f $Color.R, $Color.G, $Color.B
}

function Test-ColorClose($Color, $Expected, [int]$Tolerance = 3) {
    if ($null -eq $Color -or $null -eq $Expected) { return $false }
    return (
        [Math]::Abs([int]$Color.R - [int]$Expected.R) -le $Tolerance -and
        [Math]::Abs([int]$Color.G - [int]$Expected.G) -le $Tolerance -and
        [Math]::Abs([int]$Color.B - [int]$Expected.B) -le $Tolerance
    )
}

try {
    $oldDpi = [CaptureTrace]::SetThreadDpiAwarenessContext([IntPtr](-4))
    if (-not [CaptureTrace]::GetCursorPos([ref]$oldCursor)) {
        throw 'Could not read the current cursor position.'
    }
    $cursorCaptured = $true
    $screenPoint = New-Object Drawing.Point -ArgumentList $oldCursor.X, $oldCursor.Y
    $screen = [Windows.Forms.Screen]::FromPoint($screenPoint)
    $working = $screen.WorkingArea
    if ($working.Width -lt 400 -or $working.Height -lt 300) {
        throw "The cursor display working area is too small for the capture fixture: $($working.Width)x$($working.Height)."
    }
    $selectionWidth = [Math]::Min(320, [Math]::Max(80, $working.Width - 160))
    $selectionHeight = [Math]::Min(180, [Math]::Max(60, $working.Height - 160))
    $selectionLeft = $working.Left + [int](($working.Width - $selectionWidth) / 2)
    $selectionTop = $working.Top + [int](($working.Height - $selectionHeight) / 2)
    $selectionRight = $selectionLeft + $selectionWidth
    $selectionBottom = $selectionTop + $selectionHeight
    $swatchWidth = [Math]::Min(48, [int]($selectionWidth / 3))
    $swatchHeight = [Math]::Min(36, [int]($selectionHeight / 3))
    $swatchLeft = $selectionLeft + [int](($selectionWidth - $swatchWidth) / 2)
    $swatchTop = $selectionTop + [int](($selectionHeight - $swatchHeight) / 2)
    $swatchCenterX = $swatchLeft + [int]($swatchWidth / 2)
    $swatchCenterY = $swatchTop + [int]($swatchHeight / 2)
    $freshSampleX = $selectionLeft + 12
    $freshSampleY = $selectionTop + 12
    $backgroundRelX = 8
    $backgroundRelY = 8
    $swatchRelX = ($swatchLeft - $selectionLeft) + [int]($swatchWidth / 2)
    $swatchRelY = ($swatchTop - $selectionTop) + [int]($swatchHeight / 2)
    $report.FixtureWorkingArea = "$($working.Left),$($working.Top),$($working.Width),$($working.Height)"
    $report.SelectionRegion = "$selectionLeft,$selectionTop,$selectionWidth,$selectionHeight"

    $fixture = New-Object Windows.Forms.Form
    $fixture.Text = 'Commandeer capture fixture'
    $fixture.FormBorderStyle = [Windows.Forms.FormBorderStyle]::None
    $fixture.StartPosition = [Windows.Forms.FormStartPosition]::Manual
    $fixture.TopMost = $true
    $fixture.ShowInTaskbar = $false
    $fixture.Bounds = $working
    $fixture.BackColor = $fixtureColorFirst
    $script:swatchPaintColor = $swatchColor
    $script:swatchPaintRect = New-Object Drawing.Rectangle -ArgumentList (
        ($swatchLeft - $working.Left), ($swatchTop - $working.Top), $swatchWidth, $swatchHeight
    )
    $fixture.Add_Paint({
        param($sender, $eventArgs)
        $brush = New-Object Drawing.SolidBrush($script:swatchPaintColor)
        try {
            $eventArgs.Graphics.FillRectangle($brush, $script:swatchPaintRect)
        } finally {
            $brush.Dispose()
        }
    })
    $fixture.Show()
    $clientOrigin = $fixture.PointToScreen([Drawing.Point]::Empty)
    $script:swatchPaintRect = New-Object Drawing.Rectangle -ArgumentList (
        ($swatchLeft - $clientOrigin.X), ($swatchTop - $clientOrigin.Y), $swatchWidth, $swatchHeight
    )
    Ensure-FixtureForeground $fixture

    $previousCaptureDir = $env:COMMANDEER_CAPTURE_DIR
    $env:COMMANDEER_CAPTURE_DIR = $captureDirectory
    try {
        $app = Start-Process -FilePath $executablePath -PassThru
    } finally {
        if ($null -eq $previousCaptureDir) {
            Remove-Item Env:\COMMANDEER_CAPTURE_DIR -ErrorAction SilentlyContinue
        } else {
            $env:COMMANDEER_CAPTURE_DIR = $previousCaptureDir
        }
    }
    $startedProcessId = $app.Id
    $report.ProcessId = $startedProcessId
    if ($StartupDelayMs -gt 0) { Start-Sleep -Milliseconds $StartupDelayMs }
    if ($app.HasExited) { throw "Candidate exited at startup with code $($app.ExitCode)." }
    Ensure-FixtureForeground $fixture
    $fixture.TopMost = $false

    # Scenario 1: Insert capture, synthetic selection, Escape cancellation.
    $activeScenario = [ordered]@{
        Scenario = 'first-capture-escape'
        ClipboardAffecting = $false
        TimingNote = $report.TimingNote
    }
    Ensure-FixtureForeground $fixture
    $activeScenario.FixtureForegroundBeforeInsert = $true
    $captureTimer = [Diagnostics.Stopwatch]::StartNew()
    Send-Key 0x2D
    $ready = Wait-OverlayReady $startedProcessId $CaptureTimeoutMs 'first capture' $captureTimer
    Add-ReadyFields $activeScenario $ready
    if (-not $ready.Success) { throw $ready.Failure }
    Invoke-SelectionDrag $startedProcessId $ready.OverlayHandle $selectionLeft $selectionTop $selectionRight $selectionBottom
    $activeScenario.SelectionInjected = $true
    $activeScenario.SelectionRegion = "$selectionLeft,$selectionTop,$selectionWidth,$selectionHeight"
    Start-Sleep -Milliseconds 120
    Assert-CandidateForeground $startedProcessId $ready.OverlayHandle | Out-Null
    Send-Key 0x1B
    $hiddenMs = Wait-OverlayHidden $ready.OverlayHandle $CaptureTimeoutMs
    $activeScenario.EscapeCancelledOverlay = ($null -ne $hiddenMs)
    $activeScenario.HiddenAfterEscapeMs = $hiddenMs
    if ($null -eq $hiddenMs) {
        throw "Escape did not hide the capture overlay within $CaptureTimeoutMs ms."
    }
    $returned = (Wait-Foreground $PID 1000) -ne [IntPtr]::Zero
    $activeScenario.ReturnedToFixtureAfterEscape = $returned
    if (-not $returned) { Ensure-FixtureForeground $fixture }
    $filesAfterCancel = @(Get-ScreenshotFiles $captureDirectory)
    $activeScenario.ScreenshotCountAfterCancel = $filesAfterCancel.Count
    if ($filesAfterCancel.Count -ne 0) {
        throw 'The default capture-escape scenario unexpectedly wrote screenshot output.'
    }
    $activeScenario.Passed = $true
    $results.Add([pscustomobject]$activeScenario)
    $activeScenario = $null

    # Scenario 2: change the controlled fixture and verify a second capture is not stale.
    Set-FixtureColor $fixture $fixtureColorSecond
    $activeScenario = [ordered]@{
        Scenario = 'second-capture-freshness-escape'
        ClipboardAffecting = $false
        TimingNote = $report.TimingNote
    }
    Ensure-FixtureForeground $fixture
    $activeScenario.FixtureForegroundBeforeInsert = $true
    $captureTimer = [Diagnostics.Stopwatch]::StartNew()
    Send-Key 0x2D
    $ready = Wait-OverlayReady $startedProcessId $CaptureTimeoutMs 'second capture' $captureTimer
    Add-ReadyFields $activeScenario $ready
    if (-not $ready.Success) { throw $ready.Failure }
    Start-Sleep -Milliseconds 100
    $freshness = 'indeterminate'
    $sampledHex = $null
    for ($attempt = 0; $attempt -lt 5; $attempt++) {
        [Windows.Forms.Application]::DoEvents()
        $pixel = Read-ScreenPixel $freshSampleX $freshSampleY
        $sampledHex = '#{0:X2}{1:X2}{2:X2}' -f $pixel.R, $pixel.G, $pixel.B
        if ($pixel.B -gt $pixel.R) {
            $freshness = 'stale'
            break
        }
        if ($pixel.R -gt $pixel.B) {
            $freshness = 'fresh'
            break
        }
        Start-Sleep -Milliseconds 40
    }
    $activeScenario.FreshnessSamplePixel = $sampledHex
    $activeScenario.FreshnessClassification = $freshness
    if ($freshness -ne 'fresh') {
        throw "Second capture did not show the changed fixture color (classification=$freshness, sampled pixel=$sampledHex, stale=blue-dominant, fresh=red-dominant)."
    }
    Invoke-SelectionDrag $startedProcessId $ready.OverlayHandle $selectionLeft $selectionTop $selectionRight $selectionBottom
    $activeScenario.SelectionInjected = $true
    $activeScenario.SelectionRegion = "$selectionLeft,$selectionTop,$selectionWidth,$selectionHeight"
    Start-Sleep -Milliseconds 120
    Assert-CandidateForeground $startedProcessId $ready.OverlayHandle | Out-Null
    Send-Key 0x1B
    $hiddenMs = Wait-OverlayHidden $ready.OverlayHandle $CaptureTimeoutMs
    $activeScenario.EscapeCancelledOverlay = ($null -ne $hiddenMs)
    $activeScenario.HiddenAfterEscapeMs = $hiddenMs
    if ($null -eq $hiddenMs) {
        throw "Escape did not hide the second capture overlay within $CaptureTimeoutMs ms."
    }
    $returned = (Wait-Foreground $PID 1000) -ne [IntPtr]::Zero
    $activeScenario.ReturnedToFixtureAfterEscape = $returned
    if (-not $returned) { Ensure-FixtureForeground $fixture }
    $filesAfterCancel = @(Get-ScreenshotFiles $captureDirectory)
    $activeScenario.ScreenshotCountAfterCancel = $filesAfterCancel.Count
    if ($filesAfterCancel.Count -ne 0) {
        throw 'The second-capture escape scenario unexpectedly wrote screenshot output without -AllowClipboardAndSave.'
    }
    $activeScenario.Passed = $true
    $results.Add([pscustomobject]$activeScenario)
    $activeScenario = $null

    if ($AllowClipboardAndSave) {
        # Scenario 3: Enter saves the annotated crop to COMMANDEER_CAPTURE_DIR and copies the image.
        $beforeFiles = @(Get-ScreenshotFiles $captureDirectory)
        $activeScenario = [ordered]@{
            Scenario = 'enter-save-png-clipboard-image'
            ClipboardAffecting = $true
            TimingNote = $report.TimingNote
        }
        Ensure-FixtureForeground $fixture
        $activeScenario.FixtureForegroundBeforeInsert = $true
        $captureTimer = [Diagnostics.Stopwatch]::StartNew()
        Send-Key 0x2D
        $ready = Wait-OverlayReady $startedProcessId $CaptureTimeoutMs 'save capture' $captureTimer
        Add-ReadyFields $activeScenario $ready
        if (-not $ready.Success) { throw $ready.Failure }
        Invoke-SelectionDrag $startedProcessId $ready.OverlayHandle $selectionLeft $selectionTop $selectionRight $selectionBottom
        $activeScenario.SelectionInjected = $true
        $activeScenario.SelectionRegion = "$selectionLeft,$selectionTop,$selectionWidth,$selectionHeight"
        Start-Sleep -Milliseconds 120
        Assert-CandidateForeground $startedProcessId $ready.OverlayHandle | Out-Null
        Send-Key 0x0D
        $hiddenMs = Wait-OverlayHidden $ready.OverlayHandle $CaptureTimeoutMs
        $activeScenario.HiddenAfterEnterMs = $hiddenMs
        if ($null -eq $hiddenMs) {
            throw "Enter did not finish and hide the capture overlay within $CaptureTimeoutMs ms."
        }
        $returned = (Wait-Foreground $PID 1000) -ne [IntPtr]::Zero
        $activeScenario.ReturnedToFixtureAfterSave = $returned
        if (-not $returned) { Ensure-FixtureForeground $fixture }
        $newFile = Wait-NewScreenshot $captureDirectory $beforeFiles.Count $CaptureTimeoutMs
        $activeScenario.PngSaved = ($null -ne $newFile)
        if ($null -eq $newFile) {
            throw 'Enter did not write a PNG into COMMANDEER_CAPTURE_DIR.'
        }
        $activeScenario.PngFile = $newFile.Name
        $info = Get-ScreenshotInfo $newFile.FullName $swatchRelX $swatchRelY $backgroundRelX $backgroundRelY
        $activeScenario.PngWidth = $info.Width
        $activeScenario.PngHeight = $info.Height
        $activeScenario.ExpectedWidth = $selectionWidth
        $activeScenario.ExpectedHeight = $selectionHeight
        $activeScenario.PngDimensionsMatch = (
            [Math]::Abs($info.Width - $selectionWidth) -le 3 -and
            [Math]::Abs($info.Height - $selectionHeight) -le 3
        )
        $activeScenario.PngSwatchPixel = if ($null -ne $info.SwatchPixel) { Get-ColorHex $info.SwatchPixel } else { $null }
        $activeScenario.PngBackgroundPixel = if ($null -ne $info.BackgroundPixel) { Get-ColorHex $info.BackgroundPixel } else { $null }
        $activeScenario.PngSwatchMatchesFixture = (Test-ColorClose $info.SwatchPixel $swatchColor)
        $activeScenario.PngBackgroundMatchesFixture = (Test-ColorClose $info.BackgroundPixel $fixtureColorSecond)
        $activeScenario.ClipboardImagePresent = (
            [CaptureTrace]::ClipboardHasFormat(2) -or
            [CaptureTrace]::ClipboardHasFormat(8) -or
            [CaptureTrace]::ClipboardHasFormat(17)
        )
        if (-not $activeScenario.PngDimensionsMatch) {
            throw "Saved PNG dimensions $($info.Width)x$($info.Height) do not match the synthetic selection ${selectionWidth}x${selectionHeight}."
        }
        if (-not $activeScenario.PngSwatchMatchesFixture -or -not $activeScenario.PngBackgroundMatchesFixture) {
            throw "Saved PNG pixels do not match the controlled fixture (swatch=$($activeScenario.PngSwatchPixel), background=$($activeScenario.PngBackgroundPixel))."
        }
        if (-not $activeScenario.ClipboardImagePresent) {
            throw 'Enter did not place an image on the clipboard.'
        }
        $activeScenario.Passed = $true
        $results.Add([pscustomobject]$activeScenario)
        $activeScenario = $null

        # Scenario 4: Alt-click raw sample copies the raw frame hex and still saves the crop.
        $beforeFiles = @(Get-ScreenshotFiles $captureDirectory)
        $activeScenario = [ordered]@{
            Scenario = 'alt-click-raw-sample-clipboard-hex'
            ClipboardAffecting = $true
            TimingNote = $report.TimingNote
        }
        Ensure-FixtureForeground $fixture
        $activeScenario.FixtureForegroundBeforeInsert = $true
        $captureTimer = [Diagnostics.Stopwatch]::StartNew()
        Send-Key 0x2D
        $ready = Wait-OverlayReady $startedProcessId $CaptureTimeoutMs 'raw sample capture' $captureTimer
        Add-ReadyFields $activeScenario $ready
        if (-not $ready.Success) { throw $ready.Failure }
        Invoke-SelectionDrag $startedProcessId $ready.OverlayHandle $selectionLeft $selectionTop $selectionRight $selectionBottom
        $activeScenario.SelectionInjected = $true
        $activeScenario.SelectionRegion = "$selectionLeft,$selectionTop,$selectionWidth,$selectionHeight"
        Start-Sleep -Milliseconds 120
        Invoke-AltClick $startedProcessId $ready.OverlayHandle $swatchCenterX $swatchCenterY
        $hiddenMs = Wait-OverlayHidden $ready.OverlayHandle $CaptureTimeoutMs
        $activeScenario.HiddenAfterAltClickMs = $hiddenMs
        if ($null -eq $hiddenMs) {
            throw "Alt-click raw sample did not finish and hide the capture overlay within $CaptureTimeoutMs ms."
        }
        $returned = (Wait-Foreground $PID 1000) -ne [IntPtr]::Zero
        $activeScenario.ReturnedToFixtureAfterSave = $returned
        if (-not $returned) { Ensure-FixtureForeground $fixture }
        $newFile = Wait-NewScreenshot $captureDirectory $beforeFiles.Count $CaptureTimeoutMs
        $activeScenario.PngSaved = ($null -ne $newFile)
        if ($null -eq $newFile) {
            throw 'Alt-click raw sample did not write a PNG into COMMANDEER_CAPTURE_DIR.'
        }
        $activeScenario.PngFile = $newFile.Name
        $info = Get-ScreenshotInfo $newFile.FullName $swatchRelX $swatchRelY $backgroundRelX $backgroundRelY
        $activeScenario.PngWidth = $info.Width
        $activeScenario.PngHeight = $info.Height
        $activeScenario.ExpectedWidth = $selectionWidth
        $activeScenario.ExpectedHeight = $selectionHeight
        $activeScenario.PngDimensionsMatch = (
            [Math]::Abs($info.Width - $selectionWidth) -le 3 -and
            [Math]::Abs($info.Height - $selectionHeight) -le 3
        )
        $activeScenario.PngSwatchPixel = if ($null -ne $info.SwatchPixel) { Get-ColorHex $info.SwatchPixel } else { $null }
        $activeScenario.PngSwatchMatchesFixture = (Test-ColorClose $info.SwatchPixel $swatchColor)
        if (-not $activeScenario.PngDimensionsMatch) {
            throw "Raw-sample PNG dimensions $($info.Width)x$($info.Height) do not match the synthetic selection ${selectionWidth}x${selectionHeight}."
        }
        if (-not $activeScenario.PngSwatchMatchesFixture) {
            throw "Raw-sample PNG swatch pixel $($activeScenario.PngSwatchPixel) does not match the controlled swatch."
        }
        $clipboardError = 0
        $clipboardText = [CaptureTrace]::ReadClipboardText([ref]$clipboardError)
        $expectedHex = if ($null -ne $info.SwatchPixel) { Get-ColorHex $info.SwatchPixel } else { Get-ColorHex $swatchColor }
        $activeScenario.ClipboardText = $clipboardText
        $activeScenario.ClipboardTextError = $clipboardError
        $activeScenario.RawSampleExpectedHex = $expectedHex
        $activeScenario.RawSampleFixtureHex = Get-ColorHex $swatchColor
        $activeScenario.RawSampleMatchesPngSwatch = ($clipboardText -eq $expectedHex)
        $parsedHex = $null
        if ($null -ne $clipboardText -and $clipboardText -match '^#([0-9A-Fa-f]{2})([0-9A-Fa-f]{2})([0-9A-Fa-f]{2})$') {
            $parsedHex = [Drawing.Color]::FromArgb(
                [Convert]::ToInt32($Matches[1], 16),
                [Convert]::ToInt32($Matches[2], 16),
                [Convert]::ToInt32($Matches[3], 16)
            )
        }
        $activeScenario.RawSampleNearFixture = (Test-ColorClose $parsedHex $swatchColor)
        if ([string]::IsNullOrWhiteSpace($clipboardText)) {
            throw "Could not read the raw sample hex from the clipboard (error $clipboardError)."
        }
        if (-not $activeScenario.RawSampleMatchesPngSwatch) {
            throw "Raw sample clipboard value '$clipboardText' does not match the saved PNG swatch pixel '$expectedHex'."
        }
        if (-not $activeScenario.RawSampleNearFixture) {
            throw "Raw sample clipboard value '$clipboardText' does not match the controlled fixture swatch color."
        }
        $activeScenario.Passed = $true
        $results.Add([pscustomobject]$activeScenario)
        $activeScenario = $null
    }
} catch {
    if ($null -ne $activeScenario) {
        $activeScenario.Passed = $false
        $activeScenario.Error = $_.Exception.Message
        $results.Add([pscustomobject]$activeScenario)
        $activeScenario = $null
    }
    $failure = $_
} finally {
    if ($script:mouseDown) {
        try { [CaptureTrace]::MouseUp() } catch {}
        $script:mouseDown = $false
    }
    if ($script:altDown) {
        try { [CaptureTrace]::Key(0x12, $true) } catch {}
        $script:altDown = $false
    }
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
        try { [void][CaptureTrace]::SetCursorPos($oldCursor.X, $oldCursor.Y) } catch {}
    }
    try { [void][CaptureTrace]::SetThreadDpiAwarenessContext($oldDpi) } catch {}
}

$report.Scenarios = $results.ToArray()
$report.ScreenshotFiles = @(@(Get-ScreenshotFiles $captureDirectory) | ForEach-Object { $_.Name })
$report.Error = if ($null -ne $failure) { $failure.Exception.Message } else { $null }
$report.FinishedAt = (Get-Date).ToString('o')
$json = $report | ConvertTo-Json -Depth 8
[IO.File]::WriteAllText($reportPath, $json, (New-Object Text.UTF8Encoding $false))

Write-Output "Report: $reportPath"
Write-Output "Capture directory: $captureDirectory"
Write-Output "Clipboard and save checks: $([bool]$AllowClipboardAndSave)"
$results | ForEach-Object { Write-Output $_ }
if ($null -ne $failure) { throw $failure }
