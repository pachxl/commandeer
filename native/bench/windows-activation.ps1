param(
    [Parameter(Mandatory)][string]$Executable,
    [Parameter(Mandatory)][string]$OutputDirectory,
    [ValidateRange(1, 200)][int]$Samples = 25,
    [ValidateRange(0, 250)][int]$TypeDelayMs = 0,
    [switch]$CaptureDefault,
    [switch]$LaunchCharacterMap
)

$ErrorActionPreference = 'Stop'
$executablePath = (Resolve-Path -LiteralPath $Executable).Path
if (Get-Process -Name ([IO.Path]::GetFileNameWithoutExtension($executablePath)) -ErrorAction SilentlyContinue) {
    throw 'Close other instances before running the activation benchmark.'
}
New-Item -ItemType Directory -Path $OutputDirectory -Force | Out-Null
Add-Type -AssemblyName System.Windows.Forms, System.Drawing, UIAutomationClient, UIAutomationTypes
Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;

public static class ActivationTrace {
    [StructLayout(LayoutKind.Sequential)]
    public struct Rect { public int Left, Top, Right, Bottom; }

    [StructLayout(LayoutKind.Sequential)]
    public struct Point { public int X, Y; }

    [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
    [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr window, out uint process);
    [DllImport("user32.dll")] public static extern uint GetDpiForWindow(IntPtr window);
    [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr window, out Rect rectangle);
    [DllImport("user32.dll")] public static extern IntPtr SetThreadDpiAwarenessContext(IntPtr context);
    [DllImport("user32.dll")] public static extern IntPtr WindowFromPoint(Point point);
    [DllImport("user32.dll")] public static extern void keybd_event(byte key, byte scan, uint flags, IntPtr extra);
    [DllImport("user32.dll")] public static extern void mouse_event(uint flags, uint x, uint y, uint data, IntPtr extra);

    public static void Key(byte key, bool up) {
        keybd_event(key, 0, up ? 2u : 0u, IntPtr.Zero);
    }

    public static uint Owner(IntPtr window) {
        uint process;
        GetWindowThreadProcessId(window, out process);
        return process;
    }
}
'@

function Send-Key([byte]$Key) {
    [ActivationTrace]::Key($Key, $false)
    [ActivationTrace]::Key($Key, $true)
}

function Send-PaletteShortcut {
    [ActivationTrace]::Key(0x11, $false)
    try { Send-Key 0x20 }
    finally { [ActivationTrace]::Key(0x11, $true) }
}

function Wait-Foreground([int]$ProcessId, [int]$TimeoutMs = 2000) {
    $timer = [Diagnostics.Stopwatch]::StartNew()
    do {
        $window = [ActivationTrace]::GetForegroundWindow()
        if ([ActivationTrace]::Owner($window) -eq $ProcessId) { return $window }
        [Windows.Forms.Application]::DoEvents()
        [Threading.Thread]::Yield() | Out-Null
    } while ($timer.ElapsedMilliseconds -lt $TimeoutMs)
    return [IntPtr]::Zero
}

function Read-PaletteEdits([IntPtr]$Window) {
    try {
        $root = [Windows.Automation.AutomationElement]::FromHandle($Window)
        $condition = New-Object Windows.Automation.PropertyCondition(
            [Windows.Automation.AutomationElement]::ControlTypeProperty,
            [Windows.Automation.ControlType]::Edit
        )
        $edits = $root.FindAll([Windows.Automation.TreeScope]::Descendants, $condition)
        foreach ($edit in $edits) {
            $pattern = $null
            if ($edit.TryGetCurrentPattern([Windows.Automation.ValuePattern]::Pattern, [ref]$pattern)) {
                $pattern.Current.Value
            }
        }
    } catch [Windows.Automation.ElementNotAvailableException] {}
}

function Save-PaletteFrame([IntPtr]$Window) {
    $rect = New-Object ActivationTrace+Rect
    if (-not [ActivationTrace]::GetWindowRect($Window, [ref]$rect)) { throw 'Palette bounds unavailable.' }
    $image = New-Object Drawing.Bitmap(($rect.Right - $rect.Left), ($rect.Bottom - $rect.Top))
    $graphics = [Drawing.Graphics]::FromImage($image)
    try {
        $graphics.CopyFromScreen($rect.Left, $rect.Top, 0, 0, $image.Size)
        $image.Save((Join-Path $OutputDirectory 'default.png'), [Drawing.Imaging.ImageFormat]::Png)
    } finally {
        $graphics.Dispose()
        $image.Dispose()
    }
}

$oldDpi = [ActivationTrace]::SetThreadDpiAwarenessContext([IntPtr](-4))
$oldCursor = [Windows.Forms.Cursor]::Position
$fixture = New-Object Windows.Forms.Form
$fixture.Text = 'Commandeer activation fixture'
$fixture.FormBorderStyle = [Windows.Forms.FormBorderStyle]::None
$fixture.StartPosition = [Windows.Forms.FormStartPosition]::Manual
$fixture.TopMost = $true
$screen = [Windows.Forms.Screen]::FromPoint($oldCursor)
$fixture.Bounds = $screen.WorkingArea
$fixture.BackColor = [Drawing.Color]::FromArgb(46, 52, 68)
$editor = New-Object Windows.Forms.TextBox
$editor.Location = New-Object Drawing.Point(24, 24)
$editor.Width = 240
$fixture.Controls.Add($editor)
$app = $null
try {
    $fixture.Show()
    $fixture.Activate()
    $editor.Focus() | Out-Null
    [Windows.Forms.Cursor]::Position = New-Object Drawing.Point(
        ($fixture.Right - 32), ($fixture.Bottom - 32)
    )
    $app = Start-Process -FilePath $executablePath -PassThru -WindowStyle Hidden
    Start-Sleep -Seconds 4
    if ($app.HasExited) { throw "Application exited at startup with code $($app.ExitCode)." }
    $fixture.Activate()
    $editor.Focus() | Out-Null
    if ([ActivationTrace]::Owner([ActivationTrace]::GetForegroundWindow()) -ne $PID) {
        $point = New-Object ActivationTrace+Point
        $point.X = [Windows.Forms.Cursor]::Position.X
        $point.Y = [Windows.Forms.Cursor]::Position.Y
        if ([ActivationTrace]::Owner([ActivationTrace]::WindowFromPoint($point)) -eq $PID) {
            [ActivationTrace]::mouse_event(2, 0, 0, 0, [IntPtr]::Zero)
            [ActivationTrace]::mouse_event(4, 0, 0, 0, [IntPtr]::Zero)
        }
    }
    if ((Wait-Foreground $PID) -eq [IntPtr]::Zero) { throw 'The fixture could not take foreground.' }
    $fixture.TopMost = $false

    $results = for ($sample = 0; $sample -lt $Samples; $sample++) {
        $editor.Clear()
        $editor.Focus() | Out-Null
        $timer = [Diagnostics.Stopwatch]::StartNew()
        Send-PaletteShortcut
        if ($TypeDelayMs) { Start-Sleep -Milliseconds $TypeDelayMs }
        Send-Key 0x4E
        $window = Wait-Foreground $app.Id
        $foregroundTime = $timer.Elapsed.TotalMilliseconds
        Start-Sleep -Milliseconds 170
        [Windows.Forms.Application]::DoEvents()
        $query = if ($window -ne [IntPtr]::Zero) { @(Read-PaletteEdits $window) } else { @() }
        $landedInPalette = $query -contains 'n'
        $clickAway = $sample -eq 0
        if ($window -ne [IntPtr]::Zero) {
            if ($CaptureDefault -and $sample -eq 0) {
                if ($landedInPalette) {
                    Send-Key 0x08
                    Start-Sleep -Milliseconds 300
                }
                if ([ActivationTrace]::GetForegroundWindow() -eq $window) { Save-PaletteFrame $window }
            }
            if ($clickAway) {
                [ActivationTrace]::mouse_event(2, 0, 0, 0, [IntPtr]::Zero)
                [ActivationTrace]::mouse_event(4, 0, 0, 0, [IntPtr]::Zero)
            } else {
                Send-Key 0x1B
            }
        }
        $fixtureForeground = (Wait-Foreground $PID 800) -ne [IntPtr]::Zero
        $dismissed = $window -ne [IntPtr]::Zero -and $fixtureForeground
        [pscustomobject]@{
            Sample = $sample + 1
            ForegroundMs = $(if ($window -ne [IntPtr]::Zero) { [Math]::Round($foregroundTime, 3) })
            Dpi = $(if ($window -ne [IntPtr]::Zero) { [ActivationTrace]::GetDpiForWindow($window) })
            TypeDelayMs = $TypeDelayMs
            QueryObserved = $landedInPalette
            KeyReachedPreviousWindow = $editor.Text -eq 'n'
            Dismissal = $(if ($clickAway) { 'click-away' } else { 'escape' })
            ReturnedToFixture = $dismissed
        }
        if (-not $dismissed) {
            $fixture.Activate()
            [Windows.Forms.Application]::DoEvents()
        }
        Start-Sleep -Milliseconds 50
    }
    $results | Export-Csv -NoTypeInformation -LiteralPath (Join-Path $OutputDirectory 'activation.csv')
    $results
    if ($LaunchCharacterMap) {
        if (Get-Process -Name charmap -ErrorAction SilentlyContinue) {
            throw 'Close the existing Character Map instance before the launch test.'
        }
        if ((Wait-Foreground $PID 800) -eq [IntPtr]::Zero) {
            throw 'The synthetic fixture lost focus before the launch test.'
        }
        Send-PaletteShortcut
        $window = Wait-Foreground $app.Id
        if ($window -eq [IntPtr]::Zero) { throw 'The palette did not open for the launch test.' }
        Start-Sleep -Milliseconds 150
        foreach ($key in @(0x43, 0x48, 0x41, 0x52, 0x41, 0x43, 0x54, 0x45, 0x52, 0x20, 0x4D, 0x41, 0x50)) {
            Send-Key $key
        }
        Start-Sleep -Milliseconds 200
        if (@(Read-PaletteEdits $window) -notcontains 'character map') {
            throw 'The launch query did not reach the palette. Enter was withheld.'
        }
        if ([ActivationTrace]::GetForegroundWindow() -ne $window) {
            throw 'The palette lost focus before Enter. Enter was withheld.'
        }
        $root = [Windows.Automation.AutomationElement]::FromHandle($window)
        $selected = $root.FindFirst(
            [Windows.Automation.TreeScope]::Descendants,
            (New-Object Windows.Automation.PropertyCondition(
                [Windows.Automation.SelectionItemPattern]::IsSelectedProperty, $true
            ))
        )
        if ($null -eq $selected -or $selected.Current.Name -ne 'Character Map') {
            throw 'The selected accessibility row was not Character Map. Enter was withheld.'
        }
        Send-Key 0x0D
        $launchTimer = [Diagnostics.Stopwatch]::StartNew()
        do {
            $launched = Get-Process -Name charmap -ErrorAction SilentlyContinue | Select-Object -First 1
        } until ($null -ne $launched -or $launchTimer.ElapsedMilliseconds -ge 2000)
        if ($null -eq $launched) { throw 'The Character Map launch was not observed.' }
        if (-not $launched.HasExited) {
            try { [void]$launched.WaitForInputIdle(2000) }
            catch [System.InvalidOperationException] {}
            finally {
                $launched.Refresh()
                if (-not $launched.HasExited) {
                    $launched.CloseMainWindow() | Out-Null
                    if (-not $launched.WaitForExit(1500)) { Stop-Process -Id $launched.Id }
                }
            }
        }
        Write-Output 'Search and Enter launched Windows Character Map.'
    }
} finally {
    if ($null -ne $app -and -not $app.HasExited) { Stop-Process -Id $app.Id }
    $fixture.Dispose()
    [Windows.Forms.Cursor]::Position = $oldCursor
    [ActivationTrace]::SetThreadDpiAwarenessContext($oldDpi) | Out-Null
}
