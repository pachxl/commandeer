param()

# Synthetic regression tests for latency-report.ps1. No application is
# launched; every trace is generated in a temporary directory and checked
# against known nearest-rank answers and pairing counts.

$ErrorActionPreference = 'Stop'
$reportScript = Join-Path $PSScriptRoot 'latency-report.ps1'
if (-not (Test-Path -LiteralPath $reportScript -PathType Leaf)) {
    throw "Missing report script: $reportScript"
}
$tempRoot = Join-Path ([IO.Path]::GetTempPath()) ('commandeer-latency-report-tests-' + [Guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $tempRoot -Force | Out-Null
$script:assertionCount = 0
$script:testCount = 0
$utf8NoBom = New-Object Text.UTF8Encoding $false

function Assert-True([bool]$Condition, [string]$Message) {
    $script:assertionCount++
    if (-not $Condition) { throw "FAIL: $Message" }
}

function Assert-Equal($Actual, $Expected, [string]$Message) {
    $script:assertionCount++
    if ($Actual -ne $Expected) {
        throw "FAIL: $Message (expected '$Expected', got '$Actual')"
    }
}

function Assert-Close([double]$Actual, [double]$Expected, [double]$Tolerance, [string]$Message) {
    $script:assertionCount++
    if ([Math]::Abs($Actual - $Expected) -gt $Tolerance) {
        throw "FAIL: $Message (expected $Expected +/- $Tolerance, got $Actual)"
    }
}

function New-TraceLine([double]$Ms, [string]$Mark, [long]$A = 0, [long]$B = 0) {
    $nanos = [long][Math]::Round($Ms * 1000000.0)
    return [string]::Format([Globalization.CultureInfo]::InvariantCulture, '{0},{1},{2},{3}', $nanos, $Mark, $A, $B)
}

function New-TraceFile([string]$Name, [string[]]$Lines) {
    $path = Join-Path $tempRoot $Name
    if ($null -eq $Lines -or $Lines.Count -eq 0) {
        [IO.File]::WriteAllText($path, '', $utf8NoBom)
    } else {
        [IO.File]::WriteAllText($path, (($Lines -join "`n") + "`n"), $utf8NoBom)
    }
    return $path
}

function Invoke-Report([string[]]$Trace = @(), [string[]]$Metadata = @(), [double]$RefreshHz = 60) {
    $script:testCount++
    $outDir = Join-Path $tempRoot ('out-' + $script:testCount)
    New-Item -ItemType Directory -Path $outDir -Force | Out-Null
    $arguments = @{ OutputDirectory = $outDir; RefreshHz = $RefreshHz; Quiet = $true }
    if ($Trace.Count -gt 0) { $arguments['Trace'] = $Trace }
    if ($Metadata.Count -gt 0) { $arguments['Metadata'] = $Metadata }
    & $reportScript @arguments | Out-Null
    $jsonPath = Join-Path $outDir 'latency-report.json'
    $markdownPath = Join-Path $outDir 'latency-report.md'
    Assert-True (Test-Path -LiteralPath $jsonPath -PathType Leaf) "report JSON written for test $($script:testCount)"
    Assert-True (Test-Path -LiteralPath $markdownPath -PathType Leaf) "report Markdown written for test $($script:testCount)"
    $json = [IO.File]::ReadAllText($jsonPath) | ConvertFrom-Json
    $markdown = [IO.File]::ReadAllText($markdownPath)
    return [pscustomobject]@{ Json = $json; Markdown = $markdown; OutDir = $outDir }
}

function Get-Trial($Report, [int]$InputIndex = 0, [int]$TrialIndex = 0) {
    return $Report.Json.Inputs[$InputIndex].Trials[$TrialIndex]
}

try {
    # 1. Empty trace: zero events, zero samples, null percentiles, valid output.
    $empty = New-TraceFile 'empty.csv' @()
    $report = Invoke-Report -Trace @($empty)
    $trial = Get-Trial $report
    Assert-Equal $trial.EventCount 0 'empty trace event count'
    Assert-Equal $trial.DroppedEvents 0 'empty trace dropped events'
    Assert-Equal $trial.SameSizeWrites 0 'empty trace same-size writes'
    Assert-Equal $trial.Metrics.QueryInputToRenderEnd.Count 0 'empty trace q->render count'
    Assert-Equal $trial.Metrics.QueryInputToRenderEnd.P50Ms $null 'empty trace q->render p50 null'
    Assert-Equal $trial.FrameGaps.Count 0 'empty trace frame gap count'
    Assert-True ($report.Markdown -match 'n/a') 'empty trace markdown prints n/a'
    Write-Output 'ok 1 - empty trace'

    # 2. One known single-sample sequence: all six latency metrics and work counts.
    $single = New-TraceFile 'single.csv' @(
        (New-TraceLine 0 'Show'),
        (New-TraceLine 1 'QueryInput' 1),
        (New-TraceLine 2 'RankStart' 10),
        (New-TraceLine 3 'RankEnd' 10 5),
        (New-TraceLine 4 'RenderStart' 3),
        (New-TraceLine 7 'RenderEnd'),
        (New-TraceLine 12 'Frame'),
        (New-TraceLine 20 'Hide')
    )
    $report = Invoke-Report -Trace @($single)
    $trial = Get-Trial $report
    Assert-Equal $trial.EventCount 8 'single event count'
    Assert-Close $trial.Metrics.QueryInputToRenderEnd.P50Ms 6 0.0001 'q->render 6ms'
    Assert-Close $trial.Metrics.QueryInputToFrame.P50Ms 11 0.0001 'q->frame 11ms'
    Assert-Close $trial.Metrics.KeyInputToRenderEnd.Count 0 0.0001 'key->render no sample'
    Assert-Close $trial.Metrics.RankStartToRankEnd.MaxMs 1 0.0001 'rank 1ms'
    Assert-Close $trial.Metrics.RenderStartToRenderEnd.MaxMs 3 0.0001 'render 3ms'
    Assert-Close $trial.Metrics.ShowToFrame.MaxMs 12 0.0001 'show->frame 12ms'
    Assert-Equal $trial.Work.Ranks 1 'single ranks'
    Assert-Equal $trial.Work.Renders 1 'single renders'
    Assert-Equal $trial.Interactions 1 'single interactions'
    Assert-Close $trial.PerInteraction.Ranks 1 0.0001 'single ranks per interaction'
    Assert-Equal $trial.Pairing.CoalescedQueryInputs 0 'single coalesced queries'
    Assert-Equal $trial.Pairing.UnmatchedQueryInputs 0 'single unmatched queries'
    Write-Output 'ok 2 - single sample'

    # 3. Nearest-rank percentiles with five known latencies (1..5 ms).
    $lines = New-Object System.Collections.Generic.List[string]
    $lines.Add((New-TraceLine 0 'Show'))
    for ($i = 1; $i -le 5; $i++) {
        $base = 10.0 * $i
        $lines.Add((New-TraceLine $base 'QueryInput' 1))
        $lines.Add((New-TraceLine $base 'RenderStart' 1))
        $lines.Add((New-TraceLine ($base + $i) 'RenderEnd'))
        $lines.Add((New-TraceLine ($base + $i + 1) 'Frame'))
    }
    $lines.Add((New-TraceLine 100 'Hide'))
    $percentileTrace = New-TraceFile 'percentiles.csv' $lines.ToArray()
    $report = Invoke-Report -Trace @($percentileTrace)
    $trial = Get-Trial $report
    Assert-Equal $trial.Metrics.QueryInputToRenderEnd.Count 5 'nearest-rank sample count'
    Assert-Close $trial.Metrics.QueryInputToRenderEnd.P50Ms 3 0.0001 'nearest-rank p50 of 1..5 is 3'
    Assert-Close $trial.Metrics.QueryInputToRenderEnd.P95Ms 5 0.0001 'nearest-rank p95 of 1..5 is 5'
    Assert-Close $trial.Metrics.QueryInputToRenderEnd.P99Ms 5 0.0001 'nearest-rank p99 of 1..5 is 5'
    Assert-Close $trial.Metrics.QueryInputToRenderEnd.MaxMs 5 0.0001 'max of 1..5 is 5'
    Assert-Close $trial.Metrics.QueryInputToFrame.P50Ms 4 0.0001 'q->frame p50 of 2..6 is 4'
    Assert-Close $trial.Metrics.QueryInputToFrame.P95Ms 6 0.0001 'q->frame p95 of 2..6 is 6'
    Assert-Equal $trial.Metrics.ShowToFrame.Count 1 'show->frame only first frame per show'
    Assert-Close $trial.Metrics.ShowToFrame.MaxMs 12 0.0001 'show->frame first frame at 12ms'
    Write-Output 'ok 3 - nearest-rank percentiles'

    # 4. Coalesced QueryInput and KeyInput marks: last input wins, earlier ones count as coalesced.
    $coalesced = New-TraceFile 'coalesced.csv' @(
        (New-TraceLine 0 'Show'),
        (New-TraceLine 1 'QueryInput' 1),
        (New-TraceLine 2 'QueryInput' 2),
        (New-TraceLine 3 'QueryInput' 3),
        (New-TraceLine 4 'RankStart' 10),
        (New-TraceLine 5 'RankEnd' 10 5),
        (New-TraceLine 6 'RenderStart' 2),
        (New-TraceLine 9 'RenderEnd'),
        (New-TraceLine 15 'Frame'),
        (New-TraceLine 20 'Hide'),
        (New-TraceLine 30 'Show'),
        (New-TraceLine 31 'KeyInput'),
        (New-TraceLine 32 'KeyInput'),
        (New-TraceLine 33 'RenderStart' 2),
        (New-TraceLine 34 'RenderEnd'),
        (New-TraceLine 35 'Frame'),
        (New-TraceLine 40 'Hide')
    )
    $report = Invoke-Report -Trace @($coalesced)
    $trial = Get-Trial $report
    Assert-Equal $trial.Counts.QueryInput 3 'coalesced query count'
    Assert-Equal $trial.Counts.KeyInput 2 'coalesced key count'
    Assert-Equal $trial.Pairing.CoalescedQueryInputs 2 'two earlier queries coalesced'
    Assert-Equal $trial.Pairing.UnmatchedQueryInputs 0 'no unmatched queries'
    Assert-Equal $trial.Pairing.CoalescedKeyInputs 1 'one earlier key coalesced'
    Assert-Equal $trial.Pairing.UnmatchedKeyInputs 0 'no unmatched keys'
    Assert-Equal $trial.Metrics.QueryInputToRenderEnd.Count 1 'one query->render sample'
    Assert-Close $trial.Metrics.QueryInputToRenderEnd.MaxMs 6 0.0001 'latest query (3ms) to render (9ms) is 6ms'
    Assert-Equal $trial.Metrics.QueryInputToFrame.Count 1 'one query->frame sample'
    Assert-Close $trial.Metrics.QueryInputToFrame.MaxMs 12 0.0001 'latest query (3ms) to frame (15ms) is 12ms'
    Assert-Equal $trial.Metrics.KeyInputToRenderEnd.Count 1 'one key->render sample'
    Assert-Close $trial.Metrics.KeyInputToRenderEnd.MaxMs 2 0.0001 'latest key (32ms) to render (34ms) is 2ms'
    Assert-Equal $trial.Metrics.ShowToFrame.Count 2 'two show->frame samples'
    Assert-Close $trial.Metrics.ShowToFrame.P50Ms 5 0.0001 'show->frame p50 nearest rank of 5,15 is 5'
    Assert-Close $trial.Metrics.ShowToFrame.P95Ms 15 0.0001 'show->frame p95 of 5,15 is 15'
    Write-Output 'ok 4 - coalesced input'

    # 5. Missing renders and missing frames.
    $missing = New-TraceFile 'missing.csv' @(
        (New-TraceLine 0 'Show'),
        (New-TraceLine 1 'QueryInput' 1),
        (New-TraceLine 4 'RenderStart' 3),
        (New-TraceLine 9 'RenderEnd'),
        (New-TraceLine 15 'Frame'),
        (New-TraceLine 20 'KeyInput'),
        (New-TraceLine 21 'RenderStart' 1),
        (New-TraceLine 23 'RenderEnd'),
        (New-TraceLine 30 'QueryInput' 1),
        (New-TraceLine 40 'Hide')
    )
    $report = Invoke-Report -Trace @($missing)
    $trial = Get-Trial $report
    Assert-Equal $trial.Metrics.QueryInputToRenderEnd.Count 1 'missing render leaves one query->render sample'
    Assert-Close $trial.Metrics.QueryInputToRenderEnd.MaxMs 8 0.0001 'paired query->render is 8ms'
    Assert-Equal $trial.Pairing.UnmatchedQueryInputs 1 'trailing query without render is unmatched'
    Assert-Equal $trial.Metrics.QueryInputToFrame.Count 1 'first render gets the frame'
    Assert-Close $trial.Metrics.QueryInputToFrame.MaxMs 14 0.0001 'first query (1ms) to frame (15ms) is 14ms'
    Assert-Equal $trial.Metrics.KeyInputToRenderEnd.Count 1 'key->render paired'
    Assert-Close $trial.Metrics.KeyInputToRenderEnd.MaxMs 3 0.0001 'key 20ms to render 23ms is 3ms'
    Assert-Equal $trial.Pairing.UnpairedRendersForFrame 1 'second render has no frame'
    Assert-Equal $trial.Pairing.QueriesMissingFrame 0 'second render had no query'
    $missingFrame = New-TraceFile 'missing-frame.csv' @(
        (New-TraceLine 0 'Show'),
        (New-TraceLine 1 'QueryInput' 1),
        (New-TraceLine 2 'RenderStart' 1),
        (New-TraceLine 5 'RenderEnd'),
        (New-TraceLine 10 'Hide')
    )
    $report = Invoke-Report -Trace @($missingFrame)
    $trial = Get-Trial $report
    Assert-Equal $trial.Metrics.QueryInputToRenderEnd.Count 1 'render without frame still pairs query->render'
    Assert-Close $trial.Metrics.QueryInputToRenderEnd.MaxMs 4 0.0001 'query 1ms to render 5ms is 4ms'
    Assert-Equal $trial.Metrics.QueryInputToFrame.Count 0 'render without frame yields no query->frame sample'
    Assert-Equal $trial.Pairing.UnpairedRendersForFrame 1 'render left without frame'
    Assert-Equal $trial.Pairing.QueriesMissingFrame 1 'query-carrying render left without frame'
    Assert-Equal $trial.Pairing.UnmatchedShowSamples 1 'show left without frame'
    Assert-Equal $trial.Metrics.ShowToFrame.Count 0 'no show->frame sample'
    Write-Output 'ok 5 - missing renders and frames'

    # 6. Dropped event summary lines and malformed lines do not become samples.
    $dropped = New-TraceFile 'dropped.csv' @(
        '0,Dropped,7,0',
        'not,a,number,line',
        (New-TraceLine 0 'Show'),
        (New-TraceLine 1 'QueryInput' 1),
        (New-TraceLine 2 'RenderStart' 1),
        (New-TraceLine 4 'RenderEnd'),
        (New-TraceLine 6 'Frame'),
        (New-TraceLine 10 'Hide'),
        '0,Dropped,3,0'
    )
    $report = Invoke-Report -Trace @($dropped)
    $trial = Get-Trial $report
    Assert-Equal $trial.DroppedEvents 10 'dropped counts summed'
    Assert-Equal $trial.MalformedLines 1 'malformed line counted'
    Assert-Equal $trial.EventCount 6 'valid events counted without Dropped lines'
    Assert-Equal $trial.Metrics.QueryInputToRenderEnd.Count 1 'dropped trace still pairs valid query'
    Write-Output 'ok 6 - dropped events'

    # 7. Work counts, per-interaction ratios, same-size writes, frame gaps, metadata geometry/idle.
    $work = New-TraceFile 'work.csv' @(
        (New-TraceLine 0 'Show'),
        (New-TraceLine 10 'Frame'),
        (New-TraceLine 20 'QueryInput' 1),
        (New-TraceLine 21 'RankStart' 100 0),
        (New-TraceLine 23 'RankEnd' 100 5),
        (New-TraceLine 24 'RowsBuilt' 5),
        (New-TraceLine 25 'Layout' 360),
        (New-TraceLine 26 'ResizeRequest' 360),
        (New-TraceLine 27 'ResizeWrite' 100 360),
        (New-TraceLine 28 'ResizeWrite' 100 360),
        (New-TraceLine 29 'ResizeWrite' 100 400),
        (New-TraceLine 30 'ResizeWrite' 100 400),
        (New-TraceLine 31 'ResizeSkip'),
        (New-TraceLine 32 'RenderStart' 5),
        (New-TraceLine 34 'RenderEnd'),
        (New-TraceLine 35 'IconBatch' 2),
        (New-TraceLine 35 'IconBatch' 3),
        (New-TraceLine 35 'Scroll' 1),
        (New-TraceLine 35 'Scroll' 2),
        (New-TraceLine 36 'KeyInput'),
        (New-TraceLine 37 'Frame'),
        (New-TraceLine 50 'Frame'),
        (New-TraceLine 120 'Frame'),
        (New-TraceLine 130 'Hide'),
        (New-TraceLine 150 'Frame')
    )
    $workMetadata = [ordered]@{
        Trials = @(
            [ordered]@{
                Name = 'work'
                TraceFile = 'work.csv'
                StartedAt = '2026-12-20T00:00:00.0000000Z'
                FinishedAt = '2026-12-20T00:00:01.0000000Z'
                GeometrySummary = [ordered]@{ TopChanges = 2; BottomChanges = 3; OriginShifts = 1; HeightChanges = 3 }
                IdleSummary = [ordered]@{ DurationMs = 4000; CpuTimeMs = 12.5; HandleCount = 420; PrivateMemoryBytes = 90000000 }
            }
        )
    }
    $workMetadataPath = Join-Path $tempRoot 'work-metadata.json'
    [IO.File]::WriteAllText($workMetadataPath, (ConvertTo-Json -InputObject $workMetadata -Depth 8), $utf8NoBom)
    $report = Invoke-Report -Trace @($work) -Metadata @($workMetadataPath)
    $trial = Get-Trial $report
    Assert-Equal $trial.Metrics.QueryInputToRenderEnd.Count 1 'work query->render count'
    Assert-Close $trial.Metrics.QueryInputToRenderEnd.MaxMs 14 0.0001 'query 20ms to render 34ms is 14ms'
    Assert-Close $trial.Metrics.QueryInputToFrame.MaxMs 17 0.0001 'query 20ms to frame 37ms is 17ms'
    Assert-Close $trial.Metrics.RankStartToRankEnd.MaxMs 2 0.0001 'rank 21ms to 23ms is 2ms'
    Assert-Close $trial.Metrics.RenderStartToRenderEnd.MaxMs 2 0.0001 'render 32ms to 34ms is 2ms'
    Assert-Close $trial.Metrics.ShowToFrame.MaxMs 10 0.0001 'show 0ms to frame 10ms is 10ms'
    Assert-Equal $trial.Interactions 2 'interactions = QueryInput + KeyInput'
    Assert-Equal $trial.Work.Ranks 1 'work ranks'
    Assert-Equal $trial.Work.RowsBuilt 1 'work rows built'
    Assert-Equal $trial.Work.Layouts 1 'work layouts'
    Assert-Equal $trial.Work.ResizeRequests 1 'work resize requests'
    Assert-Equal $trial.Work.ResizeWrites 4 'work resize writes'
    Assert-Equal $trial.Work.ResizeSkips 1 'work resize skips'
    Assert-Equal $trial.Work.Renders 1 'work renders'
    Assert-Equal $trial.Work.IconBatches 2 'work icon batches'
    Assert-Equal $trial.Work.Scrolls 2 'work scrolls'
    Assert-Close $trial.PerInteraction.ResizeWrites 2 0.0001 'resize writes per interaction'
    Assert-Close $trial.PerInteraction.Ranks 0.5 0.0001 'ranks per interaction'
    Assert-Equal $trial.SameSizeWrites 2 'two consecutive duplicate-size ResizeWrite pairs'
    Assert-Equal $trial.Pairing.UnmatchedKeyInputs 1 'trailing KeyInput without render unmatched'
    Assert-Equal $trial.FrameGaps.Count 3 'three active frame gaps'
    Assert-Close $trial.FrameGaps.P50Ms 27 0.0001 'frame gaps p50 nearest rank of 13,27,70 is 27'
    Assert-Close $trial.FrameGaps.P95Ms 70 0.0001 'frame gaps p95 is 70'
    Assert-Close $trial.FrameGaps.MaxMs 70 0.0001 'frame gaps max is 70'
    Assert-Close $trial.FrameGaps.LongGapThresholdMs 33.333 0.001 '2 refresh intervals at 60Hz'
    Assert-Equal $trial.FrameGaps.LongGapCount 1 'one frame gap longer than two refresh intervals'
    Assert-Equal $trial.GeometrySummary.TopChanges 2 'metadata geometry summary preserved'
    Assert-Equal $trial.IdleSummary.HandleCount 420 'metadata idle summary preserved'
    Assert-Equal $trial.StartedAt '2026-12-20T00:00:00.0000000Z' 'metadata timestamps preserved'
    Write-Output 'ok 7 - work counts, same-size writes, frame gaps, metadata'

    # 8. Side-by-side comparison of two inputs with metadata.
    $before = New-TraceFile 'before.csv' @(
        (New-TraceLine 0 'Show'),
        (New-TraceLine 1 'QueryInput' 1),
        (New-TraceLine 2 'RenderStart' 1),
        (New-TraceLine 12 'RenderEnd'),
        (New-TraceLine 15 'Frame'),
        (New-TraceLine 20 'Hide')
    )
    $after = New-TraceFile 'after.csv' @(
        (New-TraceLine 0 'Show'),
        (New-TraceLine 1 'QueryInput' 1),
        (New-TraceLine 2 'RenderStart' 1),
        (New-TraceLine 6 'RenderEnd'),
        (New-TraceLine 9 'Frame'),
        (New-TraceLine 20 'Hide')
    )
    $beforeMetaPath = Join-Path $tempRoot 'before-meta.json'
    $afterMetaPath = Join-Path $tempRoot 'after-meta.json'
    [IO.File]::WriteAllText($beforeMetaPath, (ConvertTo-Json -InputObject ([ordered]@{ Trials = @([ordered]@{ Name = 'typing'; TraceFile = 'before.csv' }) }) -Depth 6), $utf8NoBom)
    [IO.File]::WriteAllText($afterMetaPath, (ConvertTo-Json -InputObject ([ordered]@{ Trials = @([ordered]@{ Name = 'typing'; TraceFile = 'after.csv' }) }) -Depth 6), $utf8NoBom)
    $report = Invoke-Report -Trace @("$before,$after") -Metadata @("$beforeMetaPath,$afterMetaPath")
    Assert-Equal $report.Json.Inputs.Count 2 'two input reports'
    Assert-Equal $report.Json.Comparison.Count 1 'one comparison entry'
    $comparison = $report.Json.Comparison[0]
    Assert-Equal $comparison.Trial 'typing' 'comparison matches trial by metadata name'
    $metricRow = $null
    foreach ($row in $comparison.Metrics) {
        if ($row.Metric -eq 'QueryInputToRenderEnd.P50Ms') { $metricRow = $row; break }
    }
    Assert-True ($null -ne $metricRow) 'comparison has QueryInputToRenderEnd.P50Ms row'
    Assert-Close $metricRow.Before 11 0.0001 'before p50 is 11ms'
    Assert-Close $metricRow.After 5 0.0001 'after p50 is 5ms'
    Assert-Close $metricRow.Delta -6 0.0001 'delta is -6ms'
    Assert-Close $metricRow.DeltaPercent -54.55 0.01 'delta percent is -54.55'
    Assert-True ($report.Markdown -match 'Before/after comparison') 'markdown has comparison section'
    Assert-True ($report.Markdown -match '\| Metric \| Before \| After \| Delta \| Delta % \|') 'markdown has before/after table header'
    Assert-True ($report.Markdown -match 'QueryInputToRenderEnd\.P50Ms') 'markdown has comparison metric row'
    Assert-True ($report.Markdown -match 'Refresh rate used for long frame-gap threshold: 60 Hz') 'markdown formats refresh rate instead of the format string'
    Assert-True ($report.Markdown -match '(?m)^\| QueryInputToRenderEnd \| 1 \| 11 \| 11 \| 11 \| 11 \|$') 'markdown latency table prints invariant numeric values'
    Assert-True ($report.Markdown -match '(?m)^\| QueryInputToRenderEnd\.P50Ms \| 11 \| 5 \| -6 \| -54\.55 \|$') 'markdown comparison table prints invariant numeric values'
    Write-Output 'ok 8 - before/after comparison'

    # 9. Metadata-only invocation selects its trial traces.
    $report = Invoke-Report -Metadata @($beforeMetaPath)
    Assert-Equal $report.Json.Inputs.Count 1 'metadata-only resolves one input'
    Assert-Equal (Get-Trial $report).Name 'typing' 'metadata-only trial name'
    Assert-Close (Get-Trial $report).Metrics.QueryInputToRenderEnd.P50Ms 11 0.0001 'metadata-only trace value'
    Write-Output 'ok 9 - metadata-only input'

    Write-Output ("All latency-report tests passed: {0} tests, {1} assertions." -f $script:testCount, $script:assertionCount)
} finally {
    if (Test-Path -LiteralPath $tempRoot) {
        Remove-Item -LiteralPath $tempRoot -Recurse -Force -ErrorAction SilentlyContinue
    }
}
