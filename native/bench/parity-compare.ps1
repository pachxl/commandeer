param(
    [string]$ReferenceDirectory,
    [string]$NativeDirectory,
    [string]$ScenarioFile = '',
    [string]$OutputDirectory,
    [string[]]$Scenario = @(),
    [ValidateRange(0, 255)][int]$Tolerance = 12,
    [ValidateRange(1, 1000)][int]$MaxRegions = 30
)

# Standalone visual comparer for the Windows GPUI parity harness.
# Compares capture pairs named in parity-scenarios.json, ignores the configured
# 1 px caret masks, and writes a JSON summary plus an HTML report with
# reference / native / difference images. No Tauri, Rust or network dependency.

$ErrorActionPreference = 'Stop'
if ([string]::IsNullOrWhiteSpace($ScenarioFile)) {
    $ScenarioFile = Join-Path $PSScriptRoot 'parity-scenarios.json'
}

if (-not [string]::IsNullOrWhiteSpace($ScenarioFile)) {
    $ScenarioFile = (Resolve-Path -LiteralPath $ScenarioFile).Path
}

Add-Type -AssemblyName System.Drawing
if (-not ('ParityCompareCore' -as [type])) {
    Add-Type -ReferencedAssemblies System.Drawing -TypeDefinition @'
using System;
using System.Collections.Generic;
using System.Drawing;
using System.Drawing.Imaging;
using System.IO;
using System.Runtime.InteropServices;

public static class ParityCompareCore {
    public class Box {
        public int X;
        public int Y;
        public int Width;
        public int Height;
        public int Pixels;
    }

    public class Result {
        public int ReferenceWidth;
        public int ReferenceHeight;
        public int NativeWidth;
        public int NativeHeight;
        public int WidthDelta;
        public int HeightDelta;
        public bool SizeMismatch;
        public long TotalPixels;
        public long ComparedPixels;
        public long MaskedPixels;
        public long DifferingPixels;
        public double DifferingPercent;
        public int Tolerance;
        public int RegionCount;
        public List<Box> Regions = new List<Box>();
    }

    private static Bitmap LoadArgb(string path) {
        using (Bitmap source = new Bitmap(path)) {
            Bitmap copy = new Bitmap(source.Width, source.Height, PixelFormat.Format32bppArgb);
            using (Graphics graphics = Graphics.FromImage(copy)) {
                graphics.DrawImageUnscaled(source, 0, 0);
            }
            return copy;
        }
    }

    private static byte[] ReadPixels(Bitmap bitmap, out int stride) {
        Rectangle rectangle = new Rectangle(0, 0, bitmap.Width, bitmap.Height);
        BitmapData data = bitmap.LockBits(rectangle, ImageLockMode.ReadOnly, PixelFormat.Format32bppArgb);
        try {
            stride = Math.Abs(data.Stride);
            byte[] buffer = new byte[stride * bitmap.Height];
            long baseAddress = data.Scan0.ToInt64();
            int rowBytes = bitmap.Width * 4;
            for (int y = 0; y < bitmap.Height; y++) {
                IntPtr row = new IntPtr(baseAddress + (long)data.Stride * y);
                Marshal.Copy(row, buffer, y * stride, rowBytes);
            }
            return buffer;
        } finally {
            bitmap.UnlockBits(data);
        }
    }

    private static void WritePixels(Bitmap bitmap, byte[] buffer, int stride) {
        Rectangle rectangle = new Rectangle(0, 0, bitmap.Width, bitmap.Height);
        BitmapData data = bitmap.LockBits(rectangle, ImageLockMode.WriteOnly, PixelFormat.Format32bppArgb);
        try {
            long baseAddress = data.Scan0.ToInt64();
            int rowBytes = bitmap.Width * 4;
            for (int y = 0; y < bitmap.Height; y++) {
                IntPtr row = new IntPtr(baseAddress + (long)data.Stride * y);
                Marshal.Copy(buffer, y * stride, row, rowBytes);
            }
        } finally {
            bitmap.UnlockBits(data);
        }
    }

    private static bool InMask(int x, int y, int[] masks) {
        if (masks == null) { return false; }
        for (int i = 0; i + 3 < masks.Length; i += 4) {
            int mx = masks[i];
            int my = masks[i + 1];
            int mw = masks[i + 2];
            int mh = masks[i + 3];
            if (x >= mx && x < mx + mw && y >= my && y < my + mh) { return true; }
        }
        return false;
    }

    public static Result Compare(string referencePath, string nativePath, int tolerance, int[] masks, string diffPath) {
        using (Bitmap reference = LoadArgb(referencePath))
        using (Bitmap native = LoadArgb(nativePath)) {
            int rw = reference.Width;
            int rh = reference.Height;
            int nw = native.Width;
            int nh = native.Height;
            int maxW = Math.Max(rw, nw);
            int maxH = Math.Max(rh, nh);
            int refStride;
            int nativeStride;
            byte[] refPixels = ReadPixels(reference, out refStride);
            byte[] nativePixels = ReadPixels(native, out nativeStride);

            Result result = new Result();
            result.ReferenceWidth = rw;
            result.ReferenceHeight = rh;
            result.NativeWidth = nw;
            result.NativeHeight = nh;
            result.WidthDelta = nw - rw;
            result.HeightDelta = nh - rh;
            result.SizeMismatch = rw != nw || rh != nh;
            result.Tolerance = tolerance;
            result.TotalPixels = (long)maxW * (long)maxH;

            int diffStride = maxW * 4;
            byte[] diffPixels = new byte[diffStride * maxH];
            bool[] differingMap = new bool[maxW * maxH];

            for (int y = 0; y < maxH; y++) {
                for (int x = 0; x < maxW; x++) {
                    int diffOffset = y * diffStride + x * 4;
                    if (InMask(x, y, masks)) {
                        result.MaskedPixels++;
                        diffPixels[diffOffset + 0] = 90;
                        diffPixels[diffOffset + 1] = 50;
                        diffPixels[diffOffset + 2] = 40;
                        diffPixels[diffOffset + 3] = 255;
                        continue;
                    }
                    bool inRef = x < rw && y < rh;
                    bool inNative = x < nw && y < nh;
                    bool differs = false;
                    byte r = 0;
                    byte g = 0;
                    byte b = 0;
                    byte a = 255;
                    if (inRef) {
                        int offset = y * refStride + x * 4;
                        b = refPixels[offset + 0];
                        g = refPixels[offset + 1];
                        r = refPixels[offset + 2];
                        a = refPixels[offset + 3];
                    }
                    if (!inRef || !inNative) {
                        differs = true;
                    } else {
                        int offset = y * nativeStride + x * 4;
                        int db = Math.Abs(b - nativePixels[offset + 0]);
                        int dg = Math.Abs(g - nativePixels[offset + 1]);
                        int dr = Math.Abs(r - nativePixels[offset + 2]);
                        int da = Math.Abs(a - nativePixels[offset + 3]);
                        int maxDiff = Math.Max(Math.Max(db, dg), Math.Max(dr, da));
                        differs = maxDiff > tolerance;
                    }
                    if (differs) {
                        result.DifferingPixels++;
                        differingMap[y * maxW + x] = true;
                        diffPixels[diffOffset + 0] = 70;
                        diffPixels[diffOffset + 1] = 70;
                        diffPixels[diffOffset + 2] = 255;
                        diffPixels[diffOffset + 3] = 255;
                    } else {
                        byte gray = (byte)((r * 30 + g * 59 + b * 11) / 400);
                        diffPixels[diffOffset + 0] = gray;
                        diffPixels[diffOffset + 1] = gray;
                        diffPixels[diffOffset + 2] = gray;
                        diffPixels[diffOffset + 3] = 255;
                    }
                }
            }

            long compared = result.TotalPixels - result.MaskedPixels;
            result.ComparedPixels = compared;
            result.DifferingPercent = compared > 0 ? (100.0 * result.DifferingPixels / compared) : 0.0;

            bool[] visited = new bool[maxW * maxH];
            int[] stackX = new int[maxW * maxH];
            int[] stackY = new int[maxW * maxH];
            for (int y = 0; y < maxH; y++) {
                for (int x = 0; x < maxW; x++) {
                    int index = y * maxW + x;
                    if (!differingMap[index] || visited[index]) { continue; }
                    int minX = x;
                    int maxX = x;
                    int minY = y;
                    int maxY = y;
                    int count = 0;
                    int top = 0;
                    stackX[top] = x;
                    stackY[top] = y;
                    top++;
                    visited[index] = true;
                    while (top > 0) {
                        top--;
                        int cx = stackX[top];
                        int cy = stackY[top];
                        count++;
                        if (cx < minX) { minX = cx; }
                        if (cx > maxX) { maxX = cx; }
                        if (cy < minY) { minY = cy; }
                        if (cy > maxY) { maxY = cy; }
                        for (int dy = -1; dy <= 1; dy++) {
                            for (int dx = -1; dx <= 1; dx++) {
                                if (dx == 0 && dy == 0) { continue; }
                                int nx = cx + dx;
                                int ny = cy + dy;
                                if (nx < 0 || ny < 0 || nx >= maxW || ny >= maxH) { continue; }
                                int neighbor = ny * maxW + nx;
                                if (differingMap[neighbor] && !visited[neighbor]) {
                                    visited[neighbor] = true;
                                    stackX[top] = nx;
                                    stackY[top] = ny;
                                    top++;
                                }
                            }
                        }
                    }
                    Box box = new Box();
                    box.X = minX;
                    box.Y = minY;
                    box.Width = maxX - minX + 1;
                    box.Height = maxY - minY + 1;
                    box.Pixels = count;
                    result.Regions.Add(box);
                }
            }
            result.RegionCount = result.Regions.Count;
            result.Regions.Sort(delegate(Box left, Box right) {
                if (left.Pixels != right.Pixels) { return right.Pixels.CompareTo(left.Pixels); }
                if (left.Y != right.Y) { return left.Y.CompareTo(right.Y); }
                return left.X.CompareTo(right.X);
            });

            if (!string.IsNullOrEmpty(diffPath)) {
                string parent = Path.GetDirectoryName(diffPath);
                if (!string.IsNullOrEmpty(parent)) { Directory.CreateDirectory(parent); }
                using (Bitmap diffBitmap = new Bitmap(maxW, maxH, PixelFormat.Format32bppArgb)) {
                    WritePixels(diffBitmap, diffPixels, diffStride);
                    diffBitmap.Save(diffPath, ImageFormat.Png);
                }
            }
            return result;
        }
    }
}
'@
}

function ConvertTo-MaskFlat([object[]]$Masks) {
    $flat = New-Object System.Collections.Generic.List[int]
    foreach ($mask in @($Masks)) {
        if ($null -eq $mask) { continue }
        $flat.Add([int]$mask.x)
        $flat.Add([int]$mask.y)
        $flat.Add([int]$mask.width)
        $flat.Add([int]$mask.height)
    }
    return $flat.ToArray()
}

function Get-ScenarioMasks($Root, $ScenarioItem, $CaptureStep) {
    $all = New-Object System.Collections.Generic.List[object]
    $sources = @($Root.defaultMasks, $ScenarioItem.masks, $CaptureStep.masks)
    foreach ($source in $sources) {
        if ($null -eq $source) { continue }
        foreach ($mask in @($source)) {
            if ($null -ne $mask) { $all.Add($mask) }
        }
    }
    return $all.ToArray()
}

function Select-Scenarios($Root, [string[]]$Names) {
    $all = @($Root.scenarios)
    if ($null -eq $Names -or $Names.Count -eq 0) { return $all }
    $requested = New-Object System.Collections.Generic.List[string]
    foreach ($entry in $Names) {
        if ([string]::IsNullOrWhiteSpace($entry)) { continue }
        foreach ($part in ($entry -split '[,;]')) {
            $trimmed = $part.Trim()
            if ($trimmed) { $requested.Add($trimmed) }
        }
    }
    if ($requested.Count -eq 0) { return $all }
    $selected = New-Object System.Collections.Generic.List[object]
    foreach ($scenario in $all) {
        if ($requested -contains $scenario.name) { $selected.Add($scenario) }
    }
    return $selected.ToArray()
}

function HtmlEncode([string]$Value) {
    if ($null -eq $Value) { return '' }
    return [System.Net.WebUtility]::HtmlEncode($Value)
}

if ([string]::IsNullOrWhiteSpace($ReferenceDirectory) -or [string]::IsNullOrWhiteSpace($NativeDirectory) -or [string]::IsNullOrWhiteSpace($OutputDirectory)) {
    throw 'ReferenceDirectory, NativeDirectory and OutputDirectory are required.'
}
$referenceRoot = (Resolve-Path -LiteralPath $ReferenceDirectory).Path
$nativeRoot = (Resolve-Path -LiteralPath $NativeDirectory).Path
New-Item -ItemType Directory -Path $OutputDirectory -Force | Out-Null
$outputPath = (Resolve-Path -LiteralPath $OutputDirectory).Path
$scenarioRoot = [IO.File]::ReadAllText($ScenarioFile) | ConvertFrom-Json
$selectedScenarios = @(Select-Scenarios $scenarioRoot $Scenario)
if ($selectedScenarios.Count -eq 0) { throw 'No matching scenarios were found in the scenario file.' }

$referenceRootFull = $referenceRoot
$nativeRootFull = $nativeRoot
function Get-RelativeFromOutput([string]$FullPath) {
    $base = $outputPath.TrimEnd('\') + '\'
    if ($FullPath.StartsWith($base, [StringComparison]::OrdinalIgnoreCase)) {
        return $FullPath.Substring($base.Length).Replace('\', '/')
    }
    $uriBase = New-Object Uri(($base.Replace('\', '/')))
    $uriTarget = New-Object Uri(($FullPath.Replace('\', '/')))
    return $uriBase.MakeRelativeUri($uriTarget).ToString()
}

$report = [ordered]@{
    Tool = 'native/bench/parity-compare.ps1'
    GeneratedAt = (Get-Date).ToString('o')
    Tolerance = $Tolerance
    ReferenceDirectory = $referenceRootFull
    NativeDirectory = $nativeRootFull
    ScenarioFile = $ScenarioFile
    Scenarios = @()
    Summary = $null
}

$totalPairs = 0
$missingPairs = 0
$differentPairs = 0
$totalDiffering = [int64]0
$maxDifferingPercent = 0.0
$htmlRows = New-Object System.Text.StringBuilder

foreach ($scenarioItem in $selectedScenarios) {
    $scenarioRecord = [ordered]@{
        Name = $scenarioItem.name
        Description = $scenarioItem.description
        Captures = @()
    }
    [void]$htmlRows.AppendLine('<section>')
    [void]$htmlRows.AppendLine(('<h2>' + (HtmlEncode $scenarioItem.name) + '</h2>'))
    [void]$htmlRows.AppendLine(('<p class="desc">' + (HtmlEncode $scenarioItem.description) + '</p>'))
    foreach ($step in @($scenarioItem.steps)) {
        if ($step.action -ne 'capture') { continue }
        $totalPairs++
        $captureName = [string]$step.name
        $relativeImage = Join-Path $scenarioItem.name ($captureName + '.png')
        $referenceImage = Join-Path $referenceRootFull $relativeImage
        $nativeImage = Join-Path $nativeRootFull $relativeImage
        $masks = @(Get-ScenarioMasks $scenarioRoot $scenarioItem $step)
        $record = [ordered]@{
            Name = $captureName
            ReferenceImage = $referenceImage
            NativeImage = $nativeImage
            ReferencePresent = (Test-Path -LiteralPath $referenceImage -PathType Leaf)
            NativePresent = (Test-Path -LiteralPath $nativeImage -PathType Leaf)
            Masks = $masks
            Metrics = $null
            DiffImage = $null
            Missing = $false
        }
        [void]$htmlRows.AppendLine(('<div class="capture"><h3>' + (HtmlEncode $captureName) + '</h3>'))
        if (-not $record.ReferencePresent -or -not $record.NativePresent) {
            $record.Missing = $true
            $missingPairs++
            $missingText = @()
            if (-not $record.ReferencePresent) { $missingText += 'reference image missing' }
            if (-not $record.NativePresent) { $missingText += 'native image missing' }
            [void]$htmlRows.AppendLine(('<p class="missing">' + (HtmlEncode ($missingText -join '; ')) + '</p>'))
        } else {
            $diffImage = Join-Path (Join-Path (Join-Path $outputPath 'differences') $scenarioItem.name) ($captureName + '-diff.png')
            New-Item -ItemType Directory -Path (Split-Path -Parent $diffImage) -Force | Out-Null
            $flatMasks = ConvertTo-MaskFlat $masks
            $result = [ParityCompareCore]::Compare($referenceImage, $nativeImage, $Tolerance, $flatMasks, $diffImage)
            $regions = New-Object System.Collections.Generic.List[object]
            $limit = [Math]::Min($MaxRegions, $result.Regions.Count)
            for ($index = 0; $index -lt $limit; $index++) {
                $box = $result.Regions[$index]
                $regions.Add([ordered]@{
                    x = $box.X
                    y = $box.Y
                    width = $box.Width
                    height = $box.Height
                    pixels = $box.Pixels
                })
            }
            $record.DiffImage = $diffImage
            $record.Metrics = [ordered]@{
                referenceWidth = $result.ReferenceWidth
                referenceHeight = $result.ReferenceHeight
                nativeWidth = $result.NativeWidth
                nativeHeight = $result.NativeHeight
                widthDelta = $result.WidthDelta
                heightDelta = $result.HeightDelta
                sizeMismatch = $result.SizeMismatch
                totalPixels = $result.TotalPixels
                comparedPixels = $result.ComparedPixels
                maskedPixels = $result.MaskedPixels
                differingPixels = $result.DifferingPixels
                differingPercent = [Math]::Round($result.DifferingPercent, 4)
                tolerance = $result.Tolerance
                regionCount = $result.RegionCount
                regions = $regions.ToArray()
            }
            if ($result.DifferingPixels -gt 0 -or $result.SizeMismatch) { $differentPairs++ }
            $totalDiffering += $result.DifferingPixels
            if ($result.DifferingPercent -gt $maxDifferingPercent) { $maxDifferingPercent = $result.DifferingPercent }
            $referenceRel = Get-RelativeFromOutput $referenceImage
            $nativeRel = Get-RelativeFromOutput $nativeImage
            $diffRel = Get-RelativeFromOutput $diffImage
            [void]$htmlRows.AppendLine(('<table class="metrics"><tr><th>Reference</th><th>Native</th><th>Size delta</th><th>Differing</th><th>Bounding regions</th></tr>'))
            $sizeDelta = ('{0}{1:+0;-0;0} x {2}{3:+0;-0;0}' -f $result.ReferenceWidth, $result.WidthDelta, $result.ReferenceHeight, $result.HeightDelta)
            $differenceText = ('{0:N2}% ({1} px)' -f $result.DifferingPercent, $result.DifferingPixels)
            [void]$htmlRows.AppendLine(('<tr><td>{0}x{1}</td><td>{2}x{3}</td><td>{4}</td><td>{5}</td><td>{6}</td></tr></table>' -f $result.ReferenceWidth, $result.ReferenceHeight, $result.NativeWidth, $result.NativeHeight, (HtmlEncode $sizeDelta), (HtmlEncode $differenceText), $result.RegionCount))
            if ($regions.Count -gt 0) {
                [void]$htmlRows.AppendLine('<details><summary>Bounding boxes (top ' + $regions.Count + ' of ' + $result.RegionCount + ')</summary><ul>')
                foreach ($region in $regions) {
                    [void]$htmlRows.AppendLine(('<li>x={0} y={1} w={2} h={3} pixels={4}</li>' -f $region.x, $region.y, $region.width, $region.height, $region.pixels))
                }
                [void]$htmlRows.AppendLine('</ul></details>')
            }
            [void]$htmlRows.AppendLine('<div class="images">')
            [void]$htmlRows.AppendLine(('<figure><figcaption>Reference</figcaption><img src="' + (HtmlEncode $referenceRel) + '" alt="reference"></figure>'))
            [void]$htmlRows.AppendLine(('<figure><figcaption>Native</figcaption><img src="' + (HtmlEncode $nativeRel) + '" alt="native"></figure>'))
            [void]$htmlRows.AppendLine(('<figure><figcaption>Difference (red = differing, blue = masked)</figcaption><img src="' + (HtmlEncode $diffRel) + '" alt="difference"></figure>'))
            [void]$htmlRows.AppendLine('</div>')
        }
        [void]$htmlRows.AppendLine('</div>')
        $scenarioRecord.Captures += [pscustomobject]$record
    }
    [void]$htmlRows.AppendLine('</section>')
    $report.Scenarios += [pscustomobject]$scenarioRecord
}

$report.Summary = [ordered]@{
    CapturePairs = $totalPairs
    MissingPairs = $missingPairs
    DifferentPairs = $differentPairs
    TotalDifferingPixels = $totalDiffering
    MaxDifferingPercent = [Math]::Round($maxDifferingPercent, 4)
}

$jsonPath = Join-Path $outputPath 'comparison-report.json'
$htmlPath = Join-Path $outputPath 'comparison-report.html'
$utf8 = New-Object Text.UTF8Encoding $false
[IO.File]::WriteAllText($jsonPath, ($report | ConvertTo-Json -Depth 12), $utf8)

$summaryText = ('{0} capture pairs, {1} missing, {2} with differences, max {3:N2}%' -f $totalPairs, $missingPairs, $differentPairs, $maxDifferingPercent)
$html = @"
<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="utf-8">
<title>Commandeer Windows GPUI parity comparison</title>
<style>
body { font-family: 'Segoe UI', sans-serif; background: #14161f; color: #d8dee9; margin: 24px; }
h1 { font-size: 22px; } h2 { margin-top: 32px; border-bottom: 1px solid #3b4252; padding-bottom: 6px; }
h3 { font-size: 15px; margin: 18px 0 8px; } .desc { color: #8f9bb3; font-size: 13px; }
.metrics { border-collapse: collapse; margin-bottom: 10px; font-size: 12px; }
.metrics th, .metrics td { border: 1px solid #3b4252; padding: 4px 8px; text-align: left; }
.images { display: flex; flex-wrap: wrap; gap: 14px; align-items: flex-start; }
figure { margin: 0; max-width: 46%; } figcaption { font-size: 12px; color: #8f9bb3; margin-bottom: 4px; }
img { max-width: 100%; border: 1px solid #3b4252; image-rendering: auto; background: #000; }
.missing { color: #f7768e; } details { font-size: 12px; margin-bottom: 8px; color: #a9b1d6; }
</style>
</head>
<body>
<h1>Commandeer Windows GPUI parity comparison</h1>
<p>Generated $(Get-Date -Format 'yyyy-MM-dd HH:mm:ss') &middot; tolerance $Tolerance &middot; $summaryText</p>
$($htmlRows.ToString())
</body>
</html>
"@
[IO.File]::WriteAllText($htmlPath, $html, $utf8)

Write-Output "Comparison report: $jsonPath"
Write-Output "HTML report: $htmlPath"
Write-Output "Summary: $summaryText"
