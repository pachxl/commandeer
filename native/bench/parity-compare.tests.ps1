param(
    [string]$WorkDirectory = (Join-Path ([IO.Path]::GetTempPath()) ('commandeer-parity-compare-tests-' + [guid]::NewGuid().ToString('N')))
)

# Synthetic unit tests for parity-compare.ps1.
# Covers identical images, a 1 px shift, a colour change, a size mismatch and
# a masked 1 px caret. Generates only temporary PNGs and report files.

$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Drawing

$comparer = Join-Path $PSScriptRoot 'parity-compare.ps1'
if (-not (Test-Path -LiteralPath $comparer -PathType Leaf)) {
    throw "Comparer not found: $comparer"
}
New-Item -ItemType Directory -Path $WorkDirectory -Force | Out-Null
$work = (Resolve-Path -LiteralPath $WorkDirectory).Path
$utf8 = New-Object Text.UTF8Encoding $false

function New-Image([string]$Path, [int]$Width, [int]$Height, [scriptblock]$Paint) {
    $directory = Split-Path -Parent $Path
    if ($directory -and -not (Test-Path -LiteralPath $directory)) {
        New-Item -ItemType Directory -Path $directory -Force | Out-Null
    }
    $bitmap = New-Object Drawing.Bitmap($Width, $Height, [Drawing.Imaging.PixelFormat]::Format32bppArgb)
    $graphics = [Drawing.Graphics]::FromImage($bitmap)
    try {
        $graphics.Clear([Drawing.Color]::FromArgb(20, 24, 36))
        & $Paint $bitmap $graphics
        $bitmap.Save($Path, [Drawing.Imaging.ImageFormat]::Png)
    } finally {
        $graphics.Dispose()
        $bitmap.Dispose()
    }
}

function Save-Copy([string]$Source, [string]$Destination) {
    $directory = Split-Path -Parent $Destination
    if ($directory -and -not (Test-Path -LiteralPath $directory)) {
        New-Item -ItemType Directory -Path $directory -Force | Out-Null
    }
    [IO.File]::Copy($Source, $Destination, $true)
}

$referenceRoot = Join-Path $work 'captures\reference'
$nativeRoot = Join-Path $work 'captures\native'
$outputRoot = Join-Path $work 'out'

# Base synthetic frame used by most cases.
$basePath = Join-Path $work 'generated\base.png'
New-Image $basePath 48 24 {
    param($bitmap, $graphics)
    $brush = New-Object Drawing.SolidBrush([Drawing.Color]::FromArgb(122, 162, 247))
    try {
        $graphics.FillRectangle($brush, 10, 6, 16, 10)
        $graphics.DrawString('Preview', (New-Object Drawing.Font('Segoe UI', 9)), [Drawing.Brushes]::White, 6, 2)
    } finally {
        $brush.Dispose()
    }
}

# 1. Identical images.
Save-Copy $basePath (Join-Path $referenceRoot 'identical\frame.png')
Save-Copy $basePath (Join-Path $nativeRoot 'identical\frame.png')

# 2. Shifted by 1 px.
$shiftedPath = Join-Path $work 'generated\shifted.png'
New-Image $shiftedPath 48 24 {
    param($bitmap, $graphics)
    $brush = New-Object Drawing.SolidBrush([Drawing.Color]::FromArgb(122, 162, 247))
    try {
        $graphics.FillRectangle($brush, 11, 6, 16, 10)
        $graphics.DrawString('Preview', (New-Object Drawing.Font('Segoe UI', 9)), [Drawing.Brushes]::White, 7, 2)
    } finally {
        $brush.Dispose()
    }
}
Save-Copy $basePath (Join-Path $referenceRoot 'shifted\frame.png')
Save-Copy $shiftedPath (Join-Path $nativeRoot 'shifted\frame.png')

# 3. Single-pixel colour change.
$colorPath = Join-Path $work 'generated\colour.png'
$source = New-Object Drawing.Bitmap($basePath)
$bitmap = New-Object Drawing.Bitmap($source.Width, $source.Height, [Drawing.Imaging.PixelFormat]::Format32bppArgb)
try {
    $graphics = [Drawing.Graphics]::FromImage($bitmap)
    try { $graphics.DrawImageUnscaled($source, 0, 0) } finally { $graphics.Dispose() }
    $bitmap.SetPixel(4, 3, [Drawing.Color]::FromArgb(255, 255, 255))
    $bitmap.Save($colorPath, [Drawing.Imaging.ImageFormat]::Png)
} finally {
    $bitmap.Dispose()
    $source.Dispose()
}
Save-Copy $basePath (Join-Path $referenceRoot 'colour\frame.png')
Save-Copy $colorPath (Join-Path $nativeRoot 'colour\frame.png')

# 4. Size mismatch.
$smallPath = Join-Path $work 'generated\small.png'
New-Image $smallPath 40 20 { param($bitmap, $graphics) }
Save-Copy $basePath (Join-Path $referenceRoot 'size\frame.png')
Save-Copy $smallPath (Join-Path $nativeRoot 'size\frame.png')

# 5. Masked 1 px caret (also a second scenario without masks).
$caretPath = Join-Path $work 'generated\caret.png'
$source = New-Object Drawing.Bitmap($basePath)
$bitmap = New-Object Drawing.Bitmap($source.Width, $source.Height, [Drawing.Imaging.PixelFormat]::Format32bppArgb)
try {
    $graphics = [Drawing.Graphics]::FromImage($bitmap)
    try { $graphics.DrawImageUnscaled($source, 0, 0) } finally { $graphics.Dispose() }
    for ($y = 4; $y -lt 14; $y++) {
        $bitmap.SetPixel(30, $y, [Drawing.Color]::White)
    }
    $bitmap.Save($caretPath, [Drawing.Imaging.ImageFormat]::Png)
} finally {
    $bitmap.Dispose()
    $source.Dispose()
}
Save-Copy $basePath (Join-Path $referenceRoot 'masked-caret\frame.png')
Save-Copy $caretPath (Join-Path $nativeRoot 'masked-caret\frame.png')
Save-Copy $basePath (Join-Path $referenceRoot 'unmasked-caret\frame.png')
Save-Copy $caretPath (Join-Path $nativeRoot 'unmasked-caret\frame.png')

$scenarioFile = Join-Path $work 'scenarios.json'
$scenarioJson = [ordered]@{
    version = 1
    defaultMasks = @()
    scenarios = @(
        [ordered]@{ name = 'identical'; steps = @([ordered]@{ action = 'capture'; name = 'frame' }) }
        [ordered]@{ name = 'shifted'; steps = @([ordered]@{ action = 'capture'; name = 'frame' }) }
        [ordered]@{ name = 'colour'; steps = @([ordered]@{ action = 'capture'; name = 'frame' }) }
        [ordered]@{ name = 'size'; steps = @([ordered]@{ action = 'capture'; name = 'frame' }) }
        [ordered]@{
            name = 'masked-caret'
            masks = @([ordered]@{ x = 30; y = 4; width = 1; height = 10; reason = 'caret' })
            steps = @([ordered]@{ action = 'capture'; name = 'frame' })
        }
        [ordered]@{ name = 'unmasked-caret'; steps = @([ordered]@{ action = 'capture'; name = 'frame' }) }
    )
}
[IO.File]::WriteAllText($scenarioFile, ($scenarioJson | ConvertTo-Json -Depth 10), $utf8)

& $comparer -ReferenceDirectory $referenceRoot -NativeDirectory $nativeRoot -ScenarioFile $scenarioFile -OutputDirectory $outputRoot -Tolerance 12 | Out-Host
$reportPath = Join-Path $outputRoot 'comparison-report.json'
$htmlPath = Join-Path $outputRoot 'comparison-report.html'
if (-not (Test-Path -LiteralPath $reportPath)) { throw 'comparison-report.json was not written.' }
if (-not (Test-Path -LiteralPath $htmlPath)) { throw 'comparison-report.html was not written.' }
$report = [IO.File]::ReadAllText($reportPath) | ConvertFrom-Json

function Get-Metrics([string]$ScenarioName) {
    $scenario = @($report.Scenarios | Where-Object { $_.Name -eq $ScenarioName })[0]
    if ($null -eq $scenario) { throw "Scenario $ScenarioName missing from report." }
    return @($scenario.Captures)[0].Metrics
}

$failures = New-Object System.Collections.Generic.List[string]
function Assert-True([bool]$Condition, [string]$Message) {
    if (-not $Condition) { $failures.Add($Message) }
}

$identical = Get-Metrics 'identical'
Assert-True ($identical.differingPixels -eq 0) "identical: expected 0 differing pixels, got $($identical.differingPixels)"
Assert-True ($identical.differingPercent -eq 0) "identical: expected 0%, got $($identical.differingPercent)"
Assert-True (-not $identical.sizeMismatch) 'identical: unexpected size mismatch'
Assert-True ($identical.widthDelta -eq 0 -and $identical.heightDelta -eq 0) 'identical: unexpected size delta'

$shifted = Get-Metrics 'shifted'
Assert-True ($shifted.differingPixels -gt 0) 'shifted: expected differing pixels'
Assert-True ($shifted.regionCount -ge 1) 'shifted: expected at least one differing region'
Assert-True (-not $shifted.sizeMismatch) 'shifted: unexpected size mismatch'
$minX = ($shifted.regions | ForEach-Object { $_.x } | Measure-Object -Minimum).Minimum
$maxRight = ($shifted.regions | ForEach-Object { $_.x + $_.width } | Measure-Object -Maximum).Maximum
Assert-True ($minX -le 10 -and $maxRight -ge 27) "shifted: unexpected region extent x=$minX..$maxRight"

$colour = Get-Metrics 'colour'
Assert-True ($colour.differingPixels -eq 1) "colour: expected 1 differing pixel, got $($colour.differingPixels)"
Assert-True ([Math]::Abs($colour.differingPercent - 0.0868) -lt 0.01) "colour: unexpected percentage $($colour.differingPercent)"
Assert-True ($colour.regions.Count -eq 1) 'colour: expected one region'
Assert-True ($colour.regions[0].x -eq 4 -and $colour.regions[0].y -eq 3 -and $colour.regions[0].width -eq 1 -and $colour.regions[0].height -eq 1) "colour: unexpected bounding box x=$($colour.regions[0].x) y=$($colour.regions[0].y) w=$($colour.regions[0].width) h=$($colour.regions[0].height)"

$size = Get-Metrics 'size'
Assert-True ($size.sizeMismatch) 'size: expected size mismatch'
Assert-True ($size.widthDelta -eq -8 -and $size.heightDelta -eq -4) "size: expected delta -8/-4, got $($size.widthDelta)/$($size.heightDelta)"
Assert-True ($size.differingPixels -gt 0) 'size: expected differing pixels for missing area'

$masked = Get-Metrics 'masked-caret'
Assert-True ($masked.differingPixels -eq 0) "masked-caret: expected 0 differing pixels after mask, got $($masked.differingPixels)"
Assert-True ($masked.maskedPixels -eq 10) "masked-caret: expected 10 masked pixels, got $($masked.maskedPixels)"

$unmasked = Get-Metrics 'unmasked-caret'
Assert-True ($unmasked.differingPixels -eq 10) "unmasked-caret: expected 10 differing pixels, got $($unmasked.differingPixels)"
Assert-True ($unmasked.regions.Count -eq 1 -and $unmasked.regions[0].width -eq 1 -and $unmasked.regions[0].height -eq 10) 'unmasked-caret: expected 1x10 region'

$diffFile = Join-Path $outputRoot 'differences\colour\frame-diff.png'
Assert-True (Test-Path -LiteralPath $diffFile -PathType Leaf) 'colour: difference PNG was not written'
$html = [IO.File]::ReadAllText($htmlPath)
Assert-True ($html.Contains('captures/reference/colour/frame.png') -and $html.Contains('differences/colour/frame-diff.png')) 'HTML report does not reference expected images'

if ($failures.Count -gt 0) {
    foreach ($failure in $failures) { Write-Output "FAIL: $failure" }
    throw "parity-compare synthetic tests failed ($($failures.Count))."
}
Write-Output "PASS: identical, shifted-1px, colour-change, size-mismatch, masked-caret, unmasked-caret"
Write-Output "Work directory: $work"
